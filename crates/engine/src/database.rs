use crate::Repo;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Params, Transaction, TransactionBehavior};
use serde::{Serialize, de::DeserializeOwned};
use std::time::Duration;

const FILE: &str = "symbiote.db";
const SCHEMA: &str = include_str!("database.sql");
const SCHEMA_VERSION: u32 = 4;
const WAIT: Duration = Duration::from_secs(10);
const ROW_BYTES_MAX: usize = 8 * 1024 * 1024;
const READ_BYTES_MAX: usize = crate::journal::WINDOW_MAX as usize * 64 * 1024;
const _: () = {
    assert!(SCHEMA_VERSION > 0);
    assert!(READ_BYTES_MAX > ROW_BYTES_MAX);
    assert!(ROW_BYTES_MAX > crate::state::STATE_BYTES_MAX);
    assert!(ROW_BYTES_MAX > crate::journal::PROOF_BYTES_MAX + crate::journal::TRACE_BYTES_MAX);
};

pub(crate) type Saving<'a> = Transaction<'a>;

pub(crate) fn record(value: &impl Serialize, bytes_max: usize) -> Result<String> {
    assert!(bytes_max > 0);
    let text = serde_json::to_string(value)?;
    assert!(!text.is_empty());
    ensure!(text.len() <= bytes_max, "record exceeds {bytes_max} bytes");
    Ok(text)
}

pub(crate) fn rows<T: DeserializeOwned>(
    db: &Connection,
    sql: &str,
    params: impl Params,
) -> Result<Vec<T>> {
    let mut query = db.prepare(sql)?;
    assert!(query.readonly());
    assert_eq!(query.column_count(), 1);
    let mut rows = query.query(params)?;
    let (mut found, mut left) = (vec![], READ_BYTES_MAX);
    while let Some(row) = rows.next()? {
        let text = row.get_ref(0)?.as_str()?;
        ensure!(
            text.len() <= ROW_BYTES_MAX,
            "row exceeds {ROW_BYTES_MAX} bytes"
        );
        let rest = left.checked_sub(text.len());
        left = rest.context("a read exceeds its bytes")?;
        found.push(serde_json::from_str(text)?);
    }
    Ok(found)
}

impl Repo {
    pub(crate) fn database(&self) -> Result<Connection> {
        let db = Connection::open(self.state_dir.join(FILE))?;
        db.busy_timeout(WAIT)?;
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA fullfsync = ON;")?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(version <= SCHEMA_VERSION, "a newer Symbiote wrote {FILE}");
        if version < SCHEMA_VERSION {
            db.execute_batch(SCHEMA)?;
            let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
            assert_eq!(version, SCHEMA_VERSION);
        }
        assert!(db.is_autocommit());
        Ok(db)
    }

    pub(crate) fn saved(&self) -> Result<Option<Connection>> {
        let is_there = self.state_dir.join(FILE).try_exists()?;
        is_there.then(|| self.database()).transpose()
    }

    pub fn read<T: DeserializeOwned>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        let db = self.saved()?;
        db.map_or(Ok(vec![]), |db| rows(&db, sql, params))
    }

    pub(crate) fn change<T>(&self, work: impl FnOnce(&Saving<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.database()?;
        assert!(db.is_autocommit());
        let saving = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let done = work(&saving)?;
        assert!(!saving.is_autocommit());
        saving.commit()?;
        Ok(done)
    }

    pub fn write(&self, sql: &str, params: impl Params) -> Result<usize> {
        self.change(|db| Ok(db.execute(sql, params)?))
    }
}
