use crate::acceptance::approval;
use crate::database::Saving;
use crate::git::{Base, Repo};
use crate::journal;
use crate::line::{self, Progress};
use crate::round::next;
use crate::{Plan, Trace};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use symbiote_core::{Outcome, schedule::CutOff};
use tempfile::NamedTempFile;

pub(crate) const HISTORY_MAX: usize = 50;
pub(crate) const REASON_BYTES_MAX: usize = 2400;
const PAUSED: &str = "paused";
const AT_WORK: &str = "SELECT json_quote(id) FROM working
    UNION SELECT json_quote(run) FROM attempt WHERE record ->> '$.duration_ms' IS NULL";
const LOCK_LOOKS_MAX: u32 = 50;
const LOCK_LOOK: Duration = Duration::from_millis(20);
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Undo {
    pub commit: String,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Proposal {
    pub title: String,
    pub branch: String,
    pub commit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticket {
    pub id: u64,
    pub base: Base,
    pub target: String,
    pub proposal: Option<Proposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Undo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bug: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub outcome: Outcome,
}

pub fn atomic(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    ensure!(
        Path::new(name).file_name().is_some_and(|s| s == name),
        "invalid state filename"
    );
    let destination = dir.join(name);
    assert_eq!(destination.parent(), Some(dir));
    folder(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(destination)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(crate) fn folder(dir: &Path) -> Result<()> {
    assert!(dir.is_absolute());
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let is_link = dir.symlink_metadata()?.is_symlink();
        ensure!(!is_link, "invalid state directory");
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

impl Repo {
    pub fn lock(&self) -> Result<File> {
        self.transaction(false)
    }
    pub(crate) fn transaction(&self, wait: bool) -> Result<File> {
        folder(&self.state_dir)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.state_dir.join("lock"))?;
        if wait {
            file.lock()?;
            return Ok(file);
        }
        for _ in 0..LOCK_LOOKS_MAX {
            match file.try_lock() {
                Err(TryLockError::WouldBlock) => std::thread::sleep(LOCK_LOOK),
                tried => return tried.map(|()| file).context("no lock on the state"),
            }
        }
        bail!("another controller owns this checkout")
    }

    pub fn running(&self) -> Result<bool> {
        let path = self.state_dir.join("controller.lock");
        if !path.try_exists()? {
            return Ok(false);
        }
        let file = File::options().write(true).open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(err) => Err(err.into()),
        }
    }

    pub fn lease(&self) -> Result<File> {
        self.hold("controller.lock", "a controller is running")
    }

    pub(crate) fn hold(&self, name: &str, refusal: &'static str) -> Result<File> {
        assert!(!refusal.is_empty());
        folder(&self.state_dir)?;
        let file = File::options()
            .write(true)
            .truncate(false)
            .create(true)
            .open(self.state_dir.join(name))?;
        file.try_lock().context(refusal)?;
        Ok(file)
    }

    pub fn recover_workers(&self) -> Result<Vec<u64>> {
        let _lock = self.transaction(true)?;
        let jobs: Vec<_> = self.working()?.iter().map(|job| job.id).collect();
        let fixes = self.approvals()?;
        if jobs.len() + fixes.len() > 0 {
            self.change(|db| {
                for id in &jobs {
                    leave(db, *id, CutOff::Killed)?;
                }
                let mut fixes = fixes.into_iter();
                fixes.try_for_each(|fix| self.take_back(db, fix))
            })?;
        }
        assert!(self.working()?.is_empty());
        assert!(jobs.is_sorted_by(|one, next| one < next));
        let left = self.approvals()?;
        assert!(left.iter().all(|fix| fix.state == Progress::Waiting));
        Ok(jobs)
    }

    pub fn pause(&self, is_paused: bool) -> Result<Vec<u64>> {
        let _lock = self.transaction(true)?;
        let mark = self.state_dir.join(PAUSED);
        if is_paused {
            atomic(&self.state_dir, PAUSED, b"")?;
        } else if mark.try_exists()? {
            fs::remove_file(mark)?;
        }
        assert_eq!(self.is_paused()?, is_paused);
        let at_work = self.read::<u64>(AT_WORK, [])?;
        assert!(at_work.len() <= HISTORY_MAX);
        assert!(at_work.iter().all(|run| *run > 0));
        Ok(at_work)
    }

    pub fn is_paused(&self) -> Result<bool> {
        assert!(self.state_dir.is_absolute());
        Ok(self.state_dir.join(PAUSED).try_exists()?)
    }

    pub fn baseline(&self, plan: &Plan) -> Result<Option<Vec<[String; 2]>>> {
        let known = "SELECT failures FROM baseline WHERE key = ?1";
        let mut known = self.read::<Vec<[String; 2]>>(known, [plan.key()])?;
        assert!(known.len() <= 1);
        assert!(
            known
                .iter()
                .flatten()
                .flatten()
                .all(|part| !part.is_empty())
        );
        Ok(known.pop())
    }
}

pub(crate) fn observed(db: &Saving<'_>, plan: &Plan, failures: &[[String; 2]]) -> Result<()> {
    assert!(failures.iter().flatten().all(|part| !part.is_empty()));
    let sql = "INSERT OR REPLACE INTO baseline VALUES (?1, ?2)";
    let saved = db.execute(sql, (plan.key(), json!(failures).to_string()))?;
    assert_eq!(saved, 1);
    Ok(())
}

pub(crate) fn leave(db: &Saving<'_>, id: u64, by: CutOff) -> Result<Record> {
    let run = journal::trace(db, id)?.context("missing trace")?;
    let ticket = run.run;
    assert!(run.outcome.is_none());
    let goes_on = next::cut_off(db, id, by)?;
    assert!(!goes_on || by != CutOff::Unpriced);
    if !goes_on || run.prior_attempts.len() >= journal::STAGES_MAX {
        return finish(db, ticket, Outcome::Interrupted);
    }
    journal::update(db, id, Trace::set_aside)?;
    let outcome = Outcome::Interrupted;
    Ok(Record { ticket, outcome })
}

pub(crate) fn finish(db: &Saving<'_>, ticket: Ticket, outcome: Outcome) -> Result<Record> {
    assert!(ticket.id > 0);
    journal::update(db, ticket.id, |trace| trace.complete(outcome))?;
    if !matches!(outcome, Outcome::Interrupted | Outcome::Stale) {
        db.execute("DELETE FROM next WHERE run = ?1", [ticket.id])?;
    }
    if ticket.row.is_some() && ticket.bug.is_none() {
        line::settle(db, &ticket, outcome)?;
    }
    let is_open = approval(db, ticket.id)?.is_some();
    assert!(!is_open || outcome == Outcome::Ready, "left a fix behind");
    Ok(Record { ticket, outcome })
}
