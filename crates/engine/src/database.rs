use crate::{Repo, state};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Params, Transaction, TransactionBehavior};
use serde::{Serialize, de::DeserializeOwned};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::ErrorKind::AlreadyExists;
use std::path::{Path, PathBuf};
use std::time::Duration;
use symbiote_core::pace::DAY_MS;
use symbiote_core::schedule::{Pool, Slot};

pub(crate) const FILE: &str = "symbiote.db";
const SCHEMA: &str = include_str!("database.sql");
const INDEXES: &str = "CREATE TABLE IF NOT EXISTS spell (
      ended_ms INTEGER NOT NULL,
      slot INTEGER NOT NULL,
      pool INTEGER NOT NULL,
      busy_ms INTEGER NOT NULL,
      units INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS spell_ended ON spell (ended_ms);
    CREATE INDEX IF NOT EXISTS line_hunt ON line (body ->> '$.hunt')
    WHERE kind = 'bug';
    CREATE INDEX IF NOT EXISTS line_previous ON line (same) WHERE kind = 'bug';
    CREATE INDEX IF NOT EXISTS automatic_search ON run (id)
    WHERE record ->> '$.run.search.after' IS NOT NULL;
    CREATE INDEX IF NOT EXISTS run_account ON run
        (record -> '$.run.search', id, record -> '$.run.account')
        WHERE json_type(record, '$.run.search') = 'text';
    CREATE TABLE IF NOT EXISTS hunt_context (
        bug INTEGER PRIMARY KEY REFERENCES line(id) ON DELETE CASCADE,
        record TEXT NOT NULL
    ) STRICT;
    CREATE TRIGGER IF NOT EXISTS hunt_ended AFTER UPDATE OF state ON line
    WHEN new.kind = 'bug' AND new.state = 'done' BEGIN
        DELETE FROM hunt_context WHERE bug = new.id;
    END;
    CREATE TABLE IF NOT EXISTS baseline_seen (
        key TEXT PRIMARY KEY CHECK (key <> ''),
        at_ms INTEGER NOT NULL CHECK (at_ms >= 0)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS gate_failure (
        run INTEGER PRIMARY KEY REFERENCES run(id) ON DELETE CASCADE,
        head TEXT NOT NULL, parent TEXT NOT NULL CHECK (parent <> head),
        jobs TEXT NOT NULL CHECK (json_type(jobs) = 'object')
    ) STRICT;
    CREATE TABLE IF NOT EXISTS replay (
        run INTEGER NOT NULL REFERENCES run(id) ON DELETE CASCADE,
        at_ms INTEGER NOT NULL CHECK (at_ms > 0),
        nr INTEGER NOT NULL CHECK (nr >= 0),
        bug INTEGER NOT NULL, target TEXT NOT NULL, reason TEXT NOT NULL,
        test TEXT CHECK (length(CAST(test AS BLOB)) BETWEEN 1 AND 8192),
        draft TEXT CHECK (json_valid(draft)),
        landed_run INTEGER,
        refused TEXT CHECK (refused IN ('pass', 'fail', 'open')),
        landed TEXT CHECK (landed IN ('pass', 'fail', 'open')),
        base TEXT CHECK (base IN ('pass', 'fail', 'open')),
        why TEXT, done_ms INTEGER,
        PRIMARY KEY (run, at_ms, nr)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS replay_due ON replay (bug) WHERE done_ms IS NULL;
    CREATE INDEX IF NOT EXISTS replay_at ON replay (at_ms);
    CREATE TABLE IF NOT EXISTS blame (
        bug INTEGER NOT NULL REFERENCES line(id) ON DELETE CASCADE,
        fix INTEGER NOT NULL REFERENCES run(id) ON DELETE CASCADE,
        seen TEXT NOT NULL CHECK (seen IN ('pass', 'fail', 'open')),
        why TEXT,
        done_ms INTEGER NOT NULL CHECK (done_ms > 0),
        PRIMARY KEY (bug, fix)
    ) STRICT;
    CREATE UNIQUE INDEX IF NOT EXISTS blame_pass ON blame (bug) WHERE seen = 'pass';
    CREATE TABLE IF NOT EXISTS merge_seen (
        run INTEGER PRIMARY KEY REFERENCES run(id) ON DELETE CASCADE,
        at_ms INTEGER NOT NULL CHECK (at_ms > 0)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS review_again (
        run INTEGER NOT NULL REFERENCES run(id) ON DELETE CASCADE,
        at_ms INTEGER NOT NULL CHECK (at_ms > 0),
        why TEXT NOT NULL CHECK (json_type(why) = 'object'),
        PRIMARY KEY (run, at_ms)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS draft (
        run INTEGER NOT NULL REFERENCES run(id) ON DELETE CASCADE,
        at_ms INTEGER NOT NULL CHECK (at_ms > 0),
        told TEXT NOT NULL CHECK (json_type(told) = 'object'),
        PRIMARY KEY (run, at_ms)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS draft_at ON draft (at_ms, run);";
const SCHEMA_VERSION: u32 = 16;
const WAIT: Duration = Duration::from_secs(10);
const ROW_BYTES_MAX: usize = 8 * 1024 * 1024;
const READ_BYTES_MAX: usize = crate::journal::WINDOW_MAX as usize * 128 * 1024;
const _: () = {
    assert!(SCHEMA_VERSION > 0);
    assert!(READ_BYTES_MAX > ROW_BYTES_MAX);
    assert!(ROW_BYTES_MAX > crate::journal::PROOF_BYTES_MAX + crate::journal::TRACE_BYTES_MAX);
};

pub struct Saving<'a> {
    transaction: Transaction<'a>,
    pub(crate) added: RefCell<BTreeSet<symbiote_core::line::Kind>>,
}

impl<'a> std::ops::Deref for Saving<'a> {
    type Target = Transaction<'a>;

    fn deref(&self) -> &Self::Target {
        &self.transaction
    }
}

pub(crate) struct Reader {
    db: Option<Connection>,
    pub(crate) merged: crate::line::Merged,
}

pub(crate) struct Mark(Connection, u64);

pub struct Database {
    path: PathBuf,
    schema: &'static str,
    indexes: &'static str,
    version: u32,
}

pub fn record(value: &impl Serialize, bytes_max: usize) -> Result<String> {
    assert!(bytes_max > 0);
    let text = serde_json::to_string(value)?;
    assert!(!text.is_empty());
    ensure!(text.len() <= bytes_max, "record exceeds {bytes_max} bytes");
    Ok(text)
}

pub fn rows<T: DeserializeOwned>(
    db: &Connection,
    sql: &str,
    params: impl Params,
) -> Result<Vec<T>> {
    let mut found = vec![];
    scan(db, sql, params, |row| {
        found.push(row);
        Ok(())
    })?;
    Ok(found)
}

fn scan<T: DeserializeOwned>(
    db: &Connection,
    sql: &str,
    params: impl Params,
    mut visit: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut query = db.prepare(sql)?;
    assert!(query.readonly());
    assert_eq!(query.column_count(), 1);
    let mut rows = query.query(params)?;
    let mut left = READ_BYTES_MAX;
    while let Some(row) = rows.next()? {
        let text = row.get_ref(0)?.as_str()?;
        ensure!(
            text.len() <= ROW_BYTES_MAX,
            "row exceeds {ROW_BYTES_MAX} bytes"
        );
        let rest = left.checked_sub(text.len());
        left = rest.context("a read exceeds its bytes")?;
        assert!(left <= READ_BYTES_MAX);
        visit(serde_json::from_str(text)?)?;
    }
    Ok(())
}

impl Reader {
    pub(crate) fn scan<T: DeserializeOwned>(
        &self,
        sql: &str,
        params: impl Params,
        visit: impl FnMut(T) -> Result<()>,
    ) -> Result<()> {
        self.db
            .as_ref()
            .map_or(Ok(()), |db| scan(db, sql, params, visit))
    }

    pub(crate) fn read<T: DeserializeOwned>(
        &self,
        sql: &str,
        params: impl Params,
    ) -> Result<Vec<T>> {
        let db = self.db.as_ref();
        db.map_or(Ok(vec![]), |db| rows(db, sql, params))
    }
}

impl Mark {
    fn now(db: &Connection) -> Result<u64> {
        assert!(db.is_autocommit());
        let version = db.pragma_query_value(None, "data_version", |row| row.get(0))?;
        assert!(version > 0);
        Ok(version)
    }

    pub(crate) fn is_moved(&self) -> Result<bool> {
        let now = Self::now(&self.0)?;
        assert!(self.1 > 0);
        assert!(now >= self.1);
        Ok(now > self.1)
    }
}

impl Database {
    pub fn new(path: PathBuf, schema: &'static str, version: u32) -> Self {
        assert!(path.is_absolute());
        assert!(version > 0);
        assert!(schema.ends_with("COMMIT;\n"));
        Self {
            path,
            schema,
            indexes: "",
            version,
        }
    }

    fn create(&self) -> Result<()> {
        let dir = self.path.parent().context("missing folder")?;
        state::folder(dir)?;
        let draft = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
        let db = Connection::open(&draft)?;
        db.execute_batch(self.schema)?;
        assert!(db.is_autocommit());
        db.close().map_err(|(_, error)| error)?;
        match draft.persist_noclobber(&self.path) {
            Err(error) if error.error.kind() != AlreadyExists => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub(crate) fn open(&self) -> Result<Connection> {
        if !self.path.try_exists()? {
            self.create()?;
        }
        let db = Connection::open(&self.path)?;
        db.busy_timeout(WAIT)?;
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA fullfsync = ON;")?;
        self.known(&db)?;
        db.execute_batch(self.indexes)?;
        assert!(db.is_autocommit());
        Ok(db)
    }

    fn known(&self, db: &Connection) -> Result<()> {
        assert!(self.version > 0);
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let file = self.path.display();
        let is_known = version == self.version;
        ensure!(is_known, "another version of Symbiote wrote {file}");
        Ok(())
    }

    pub(crate) fn saved(&self) -> Result<Option<Connection>> {
        let is_there = self.path.try_exists()?;
        is_there.then(|| self.open()).transpose()
    }

    pub(crate) fn reader(&self) -> Result<Reader> {
        Ok(Reader {
            db: self.saved()?,
            merged: Default::default(),
        })
    }

    pub fn read<T: DeserializeOwned>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        self.reader()?.read(sql, params)
    }

    pub(crate) fn mark(&self) -> Result<Mark> {
        let db = self.open()?;
        let version = Mark::now(&db)?;
        assert!(self.path.is_absolute());
        Ok(Mark(db, version))
    }

    pub fn change<T>(&self, work: impl FnOnce(&Saving<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.open()?;
        assert!(db.is_autocommit());
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.known(&transaction)?;
        let saving = Saving {
            transaction,
            added: RefCell::default(),
        };
        let done = work(&saving)?;
        assert!(!saving.is_autocommit());
        assert!(saving.added.borrow().is_empty() || saving.total_changes() > 0);
        for kind in saving.added.into_inner() {
            crate::line::check_limit(&saving.transaction, kind)?;
        }
        saving.transaction.commit()?;
        Ok(done)
    }
}

pub(crate) fn store(state_dir: &Path) -> Database {
    assert!(state_dir.is_absolute());
    assert!(!INDEXES.is_empty());
    Database {
        indexes: INDEXES,
        ..Database::new(state_dir.join(FILE), SCHEMA, SCHEMA_VERSION)
    }
}

impl Repo {
    pub(crate) fn spell(
        &self,
        ended_ms: u64,
        slot: Slot,
        pool: Pool,
        busy_ms: u64,
        units: usize,
    ) -> Result<()> {
        assert!(ended_ms > 0);
        assert!(slot == Slot::Merge || pool == slot.pool());
        assert!(pool == Pool::Merge || units <= 1);
        assert!(slot != Slot::Merge || pool == Pool::Merge || units == 0);
        self.change(|db| {
            let since = ended_ms.saturating_sub(2 * DAY_MS);
            db.execute("DELETE FROM spell WHERE ended_ms < ?1", [since])?;
            let sql = "INSERT INTO spell (ended_ms, slot, pool, busy_ms, units)
                VALUES (?1, ?2, ?3, ?4, ?5)";
            let saved = db.execute(sql, (ended_ms, slot as u8, pool as u8, busy_ms, units))?;
            assert_eq!(saved, 1);
            Ok(())
        })
    }

    pub(crate) fn moment(&self, head: &str) -> Result<Reader> {
        assert!(head == "HEAD" || crate::git::object_id(head));
        let mut reader = self.store().reader()?;
        if let Some(db) = &reader.db {
            assert!(db.is_autocommit());
            db.execute_batch("BEGIN")?;
            reader.merged = self.merged_runs(db, head)?;
            assert!(!db.is_autocommit());
        }
        Ok(reader)
    }

    pub fn store(&self) -> Database {
        store(&self.state_dir)
    }

    pub fn read<T: DeserializeOwned>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        self.store().read(sql, params)
    }

    pub(crate) fn change<T>(&self, work: impl FnOnce(&Saving<'_>) -> Result<T>) -> Result<T> {
        self.store().change(work)
    }

    pub fn write(&self, sql: &str, params: impl Params) -> Result<usize> {
        self.change(|db| Ok(db.execute(sql, params)?))
    }
}
