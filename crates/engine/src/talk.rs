use crate::database::{self, Database, Saving, rows};
use crate::state::folder;
use crate::{Origin, Plan, Repo};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use symbiote_core::Step;
use tempfile::NamedTempFile;

pub const TALK_BYTES_MAX: usize = 4 * 1024 * 1024;
const SAVED: &str = "INSERT INTO talk (run, who, step, record) VALUES (?1, ?2, ?3, ?4)
    ON CONFLICT (run, who) DO UPDATE SET step = excluded.step, record = excluded.record";
const ENDED: &str = "DELETE FROM talk
    WHERE run NOT IN (SELECT id FROM run WHERE record ->> '$.outcome' IS NULL)
        AND run NOT IN (SELECT run FROM line
            WHERE kind = 'approval' AND state <> 'done' AND run IS NOT NULL)";
const WRITING: &str = "writing";
const WRITING_BYTES_MAX: usize = 64 * 1024;
const CHANGES: &str = "changes";
const WATCHED: &str = "watched";
const WATCHED_FOR: Duration = Duration::from_secs(10);
const _: () = {
    assert!(TALK_BYTES_MAX < 8 * 1024 * 1024);
    assert!(WRITING_BYTES_MAX < TALK_BYTES_MAX);
};

impl Origin {
    pub(crate) fn new(
        repo: &Repo,
        (run, attempt): (u64, u64),
        step: (&Step, usize, &Plan),
    ) -> Self {
        assert!(run > 0);
        assert!(attempt > 0);
        let (step, nr, plan) = step;
        let same = json!([step, nr, plan.base.head]).to_string();
        Self {
            project: repo.project(),
            run,
            attempt,
            step: format!("{:x}", Sha256::digest(same)),
        }
    }

    fn store(&self) -> Database {
        assert!(self.run > 0);
        assert!(!self.step.is_empty());
        database::store(Path::new(&self.project))
    }

    pub fn talk(&self, who: &str) -> Result<Option<(bool, Value)>> {
        assert!(!who.is_empty());
        let sql = "SELECT json_array(json(iif(step = ?3, 'true', 'false')), json(record))
            FROM talk WHERE run = ?1 AND who = ?2";
        let mut talk = self.store().read(sql, (self.run, who, &self.step))?;
        assert!(talk.len() <= 1);
        Ok(talk.pop())
    }

    pub fn begun(&self) -> Result<Vec<String>> {
        assert!(self.run > 0);
        let sql = "SELECT json_quote(who) FROM talk WHERE run = ?1 AND step = ?2 ORDER BY rowid";
        let begun = self.store().read::<String>(sql, (self.run, &self.step))?;
        assert!(begun.iter().all(|who| !who.is_empty()));
        Ok(begun)
    }

    pub fn save(&self, who: &str, talk: &impl Serialize) -> Result<()> {
        assert!(!who.is_empty());
        let record = database::record(talk, TALK_BYTES_MAX)?;
        let row = (self.run, who, &self.step, &record);
        let save = || self.store().change(|db| Ok(db.execute(SAVED, row)?));
        let saved = save().or_else(|error| {
            let cause = error.downcast_ref::<rusqlite::Error>();
            let code = cause.and_then(rusqlite::Error::sqlite_error_code);
            match code {
                Some(rusqlite::ErrorCode::DatabaseBusy) => save(),
                _ => Err(error),
            }
        })?;
        assert_eq!(saved, 1);
        Ok(())
    }
}

impl Origin {
    fn aside(&self, name: &str, said: &str) {
        assert!(self.run > 0);
        assert!(Path::new(&self.project).is_absolute());
        let dir = Path::new(&self.project).join(WRITING);
        let end = said.len().min(WRITING_BYTES_MAX);
        let keep = || -> Result<()> {
            let file = dir.join(name);
            if said.is_empty() {
                return Ok(fs::remove_file(file)?);
            }
            folder(&dir)?;
            let mut draft = NamedTempFile::new_in(&dir)?;
            draft.write_all(&said.as_bytes()[..end])?;
            draft.persist(file)?;
            Ok(())
        };
        drop(keep());
    }

    pub fn show(&self, said: &str) {
        assert!(self.run > 0);
        assert!(!self.step.is_empty());
        self.aside(&self.run.to_string(), said);
    }

    pub fn show_changes(&self, changes: &str) {
        assert!(self.run > 0);
        assert!(changes.is_empty() || changes.starts_with("diff "));
        self.aside(&format!("{}.{CHANGES}", self.run), changes);
    }

    pub fn is_watched(&self) -> bool {
        assert!(self.run > 0);
        assert!(Path::new(&self.project).is_absolute());
        let dir = Path::new(&self.project).join(WRITING);
        let seen = fs::metadata(dir.join(format!("{}.{WATCHED}", self.run)));
        let age = seen.and_then(|seen| seen.modified()).map(|at| at.elapsed());
        matches!(age, Ok(Ok(age)) if age < WATCHED_FOR)
    }

    pub fn end_changes(&self) {
        assert!(self.run > 0);
        assert!(!self.step.is_empty());
        self.show_changes("");
        self.aside(&format!("{}.{WATCHED}", self.run), "");
    }
}

impl Repo {
    fn aside(&self, name: &str) -> String {
        assert!(!name.is_empty());
        let file = self.state_dir.join(WRITING).join(name);
        let said = crate::bounded(&file, WRITING_BYTES_MAX).unwrap_or_default();
        assert!(said.len() <= WRITING_BYTES_MAX);
        String::from_utf8_lossy(&said).into_owned()
    }

    pub fn writing(&self, run: u64) -> String {
        assert!(run > 0);
        self.aside(&run.to_string())
    }

    pub fn changes(&self, run: u64) -> Result<String> {
        assert!(run > 0);
        assert!(self.state_dir.is_absolute());
        let dir = self.state_dir.join(WRITING);
        folder(&dir)?;
        let mut mark = NamedTempFile::new_in(&dir)?;
        mark.write_all(b"1")?;
        mark.persist(dir.join(format!("{run}.{WATCHED}")))?;
        let is_open = open_runs(&self.project())?.contains(&run);
        if !is_open {
            forget_closed(&self.project())?;
        }
        ensure!(is_open, "run {run} is over");
        Ok(self.aside(&format!("{run}.{CHANGES}")))
    }

    pub(crate) fn forget_writing(&self) {
        assert!(self.state_dir.is_absolute());
        let dir = self.state_dir.join(WRITING);
        assert!(dir != self.state_dir);
        drop(fs::remove_dir_all(dir));
    }

    pub(crate) fn told_probe(&self, run: u64) -> Result<Option<String>> {
        assert!(run > 0);
        let sql = "SELECT json_quote(record ->> '$.messages[1].User') FROM talk WHERE run = ?1";
        let told = self.read::<Option<String>>(sql, [run])?;
        let told = told.iter().flatten();
        let mut told = told.filter_map(|text| serde_json::from_str::<Value>(text).ok());
        let path = told.find_map(|told| told["probe_path"].as_str().map(str::to_owned));
        assert!(path.as_ref().is_none_or(|path| !path.is_empty()));
        Ok(path)
    }
}

pub fn open_runs(project: &str) -> Result<Vec<u64>> {
    assert!(!project.is_empty());
    let sql = "SELECT json(id) FROM run WHERE record ->> '$.outcome' IS NULL
        UNION SELECT json(run) FROM line
        WHERE kind = 'approval' AND state <> 'done' AND run IS NOT NULL";
    let open = database::store(Path::new(project)).read::<u64>(sql, [])?;
    assert!(open.iter().all(|run| *run > 0));
    Ok(open)
}

pub fn finished_runs(project: &str, runs: &[u64]) -> Result<Vec<u64>> {
    assert!(!project.is_empty());
    let sql = "SELECT json(id) FROM run WHERE id IN (SELECT value FROM json_each(?1))
        AND record ->> '$.outcome' IS NOT NULL AND id NOT IN (SELECT run FROM talk)
        AND id NOT IN (SELECT run FROM line
            WHERE kind = 'approval' AND state <> 'done' AND run IS NOT NULL)
        ORDER BY id";
    let store = database::store(Path::new(project));
    let finished = store.read::<u64>(sql, [serde_json::to_string(runs)?])?;
    assert!(finished.len() <= runs.len());
    assert!(finished.is_sorted());
    Ok(finished)
}

pub fn sleeping_copies(project: &str) -> Result<Vec<(String, String)>> {
    assert!(!project.is_empty());
    let sql = "SELECT json_array(t.record ->> '$.copy', t.record ->> '$.original')
        FROM talk t JOIN run r ON t.run = r.id
        WHERE r.record ->> '$.outcome' IS NULL AND r.id NOT IN (SELECT id FROM working)
            AND (r.id IN (SELECT run FROM next) OR r.id IN (
                SELECT run FROM line WHERE state = 'waiting' AND kind IN ('proof', 'fix')))
            AND t.record ->> '$.original' IS NOT NULL
        ORDER BY r.written, t.rowid";
    let store = database::store(Path::new(project));
    let copies = store.read::<(String, String)>(sql, [])?;
    assert!(copies.iter().all(|(name, _)| !name.is_empty()));
    Ok(copies)
}

pub fn save_copy(project: &str, name: &str, original: &str, patch: &str) -> Result<bool> {
    assert!(name.starts_with("talk-"));
    assert!(!original.is_empty());
    let sql = "UPDATE talk SET record = json_insert(record, '$.saved', ?3)
        WHERE record ->> '$.copy' = ?1 AND record ->> '$.original' = ?2
        AND run NOT IN (SELECT id FROM working)
        AND length(CAST(json_insert(record, '$.saved', ?3) AS BLOB)) <= ?4";
    let store = database::store(Path::new(project));
    store.change(|db| {
        let count = db.execute(sql, (name, original, patch, TALK_BYTES_MAX))?;
        ensure!(count <= 1, "shared working copy");
        Ok(count == 1)
    })
}

pub fn forget_closed(project: &str) -> Result<()> {
    assert!(Path::new(project).is_absolute());
    let dir = Path::new(project).join(WRITING);
    if !dir.is_dir() {
        return Ok(());
    }
    let named: Vec<_> = fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
    let open = open_runs(project)?;
    assert!(open.iter().all(|run| *run > 0));
    for file in named {
        let name = file.file_name();
        let run = name.to_str().and_then(|name| name.split('.').next());
        let run = run.and_then(|run| run.parse::<u64>().ok());
        if run.is_some_and(|run| !open.contains(&run)) {
            drop(fs::remove_file(file.path()));
        }
    }
    Ok(())
}

pub fn open_copies(project: &str) -> Result<Vec<String>> {
    assert!(!project.is_empty());
    let store = database::store(Path::new(project));
    let sql = "SELECT record -> '$.copy' FROM talk ORDER BY run";
    if store.read::<Value>(sql, [])?.is_empty() {
        return Ok(vec![]);
    }
    let open: Vec<String> = store.change(|db| {
        db.execute(ENDED, [])?;
        rows(db, sql, [])
    })?;
    assert!(open.iter().all(|copy| !copy.is_empty()));
    Ok(open)
}

pub(crate) fn has(db: &Saving<'_>, run: u64, who: &str) -> Result<bool> {
    let sql = "SELECT json_quote(who) FROM talk WHERE run = ?1 AND who = ?2";
    let found = rows::<String>(db, sql, (run, who))?;
    assert!(found.len() <= 1);
    assert!(run > 0);
    Ok(!found.is_empty())
}

pub(crate) fn forget(db: &Saving<'_>, run: u64, who: &str) -> Result<()> {
    assert!(run > 0);
    assert!(!who.is_empty());
    let sql = "DELETE FROM talk WHERE run = ?1 AND who GLOB ?2";
    db.execute(sql, (run, who)).map(drop).map_err(Into::into)
}

pub(crate) fn over(db: &Saving<'_>, run: u64, over: &[String]) -> Result<()> {
    assert!(run > 0);
    assert!(over.iter().all(|who| !who.is_empty()));
    over.iter().try_for_each(|who| forget(db, run, who))
}

pub(crate) fn keep(db: &Saving<'_>, run: u64, next: &Step) -> Result<()> {
    assert!(run > 0);
    let own = match next {
        Step::Hunt => "hunt",
        Step::Repair(_) | Step::Verify(_) | Step::Review(_) => "re[pv]*",
        _ => "",
    };
    let sql = "DELETE FROM talk WHERE run = ?1 AND who NOT GLOB ?2";
    db.execute(sql, (run, own))?;
    assert!(own.is_empty() || !own.ends_with('?'));
    Ok(())
}
