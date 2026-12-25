use crate::Trace;
use crate::acceptance::Delivery;
use crate::database::{self, Saving};
use crate::git::{Base, Repo};
use crate::journal;
use crate::line;
use crate::round::next;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use symbiote_core::accept::{Phase, UNSETTLED_MAX};
use symbiote_core::{Budget, Outcome, handover::Handover, schedule::CutOff};
use tempfile::NamedTempFile;

pub(crate) const HISTORY_MAX: usize = 50;
pub const BASELINE_CACHE_MAX: usize = 20;
pub const SUITE_FAILURES_MAX: usize = 32;
pub const SUITE_FIELD_BYTES_MAX: usize = 256;
const BASELINE_KEY_BYTES_MAX: usize = 128;
pub(crate) const REASON_BYTES_MAX: usize = 2400;
const FLAKY_MAX: usize = 64;
pub(crate) const STATE_BYTES_MAX: usize = 2 * 1024 * 1024;
const PAUSED: &str = "paused";
const AT_WORK: &str = "SELECT json_quote(id) FROM working
    UNION SELECT json_quote(run) FROM attempt WHERE record ->> '$.duration_ms' IS NULL";
const LOCK_LOOKS_MAX: u32 = 50;
const LOCK_LOOK: Duration = Duration::from_millis(20);
const _: () = {
    assert!(BASELINE_CACHE_MAX * SUITE_FAILURES_MAX * 2 * SUITE_FIELD_BYTES_MAX < STATE_BYTES_MAX);
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Undo {
    pub commit: String,
    pub why: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BaselineCacheEntry {
    pub key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<[String; 2]>,
    #[serde(default)]
    pub unparsed: bool,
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

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub budget: Budget,
    pub sequence: u64,
    pub baseline: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baseline_cache: Vec<BaselineCacheEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Delivery>,
    #[serde(default, skip_serializing_if = "Handover::is_empty")]
    pub waiting: Handover,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky: Vec<String>,
    #[serde(default)]
    pub suspended: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landing: Vec<Delivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    pub recent: Vec<Record>,
}

pub fn atomic(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    ensure!(
        Path::new(name).file_name().is_some_and(|s| s == name),
        "invalid state filename"
    );
    let destination = dir.join(name);
    assert_eq!(destination.parent(), Some(dir));
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(destination)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

impl Repo {
    pub fn lock(&self) -> Result<File> {
        self.transaction(false)
    }
    pub(crate) fn transaction(&self, wait: bool) -> Result<File> {
        assert!(self.state_dir.is_absolute());
        fs::create_dir_all(&self.state_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                !self.state_dir.symlink_metadata()?.is_symlink(),
                "invalid state directory"
            );
            fs::set_permissions(&self.state_dir, fs::Permissions::from_mode(0o700))?;
        }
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
        assert!(self.state_dir.is_absolute());
        fs::create_dir_all(&self.state_dir)?;
        let file = File::options()
            .write(true)
            .truncate(false)
            .create(true)
            .open(self.state_dir.join("controller.lock"))?;
        file.try_lock().context("a controller is running")?;
        Ok(file)
    }

    pub fn recover_workers(&self) -> Result<Vec<u64>> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        let jobs: Vec<_> = self.working()?.iter().map(|job| job.id).collect();
        let fixes: Vec<_> = state.open_fixes().map(|fix| fix.id).collect();
        if jobs.len() + fixes.len() > 0 {
            self.change(|db| {
                for id in &jobs {
                    state.leave(db, *id, CutOff::Killed)?;
                }
                for id in &fixes {
                    if journal::close_late(db, *id)? {
                        next::cut_off(db, *id, CutOff::Killed)?;
                    }
                }
                Ok(())
            })?;
        }
        assert!(self.working()?.is_empty());
        assert!(jobs.iter().all(|id| *id <= state.sequence));
        assert!(jobs.is_sorted_by(|one, next| one < next));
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

    pub fn state(&self) -> Result<State> {
        let saved = self.read::<State>("SELECT record FROM state", []);
        let state = saved.context("invalid state")?.pop().unwrap_or_default();
        state.validate()?;
        Ok(state)
    }

    pub fn save(&self, state: &State) -> Result<()> {
        self.change(|db| state.save(db))
    }

    pub fn idle(&self) -> Result<State> {
        let state = self.state()?;
        let is_resting = state.queue.is_empty() && self.working()?.is_empty();
        ensure!(is_resting, "work pending");
        if let Some(job) = state.deliveries().next() {
            bail!(
                "GitHub review {} pending, resume it with review --apply",
                job.id
            )
        }
        assert!(state.queue.is_empty());
        assert!(state.landing.is_empty());
        Ok(state)
    }
}

impl State {
    fn validate(&self) -> Result<()> {
        self.validate_jobs()?;
        self.validate_baseline()?;
        self.validate_history()
    }

    fn validate_jobs(&self) -> Result<()> {
        ensure!(
            self.delivery.is_some() || self.queue.is_empty(),
            "orphaned queue"
        );
        ensure!(
            self.landing.len() <= UNSETTLED_MAX
                && self.landing.iter().all(Delivery::is_merged)
                && !self.delivery.iter().any(Delivery::is_merged)
                && self.queue.iter().all(|job| job.phase == Phase::Preparing),
            "merged and waiting fixes mixed up"
        );
        ensure!(
            self.queue.len() <= HISTORY_MAX
                && self.waiting.len() <= HISTORY_MAX
                && self.waiting.ids().all(|id| id <= self.sequence)
                && self.flaky.len() <= FLAKY_MAX,
            "invalid queue size"
        );
        let mut fixes = BTreeSet::new();
        for job in self.open_fixes() {
            job.validate()?;
            let is_new = job.id <= self.sequence && fixes.insert(job.id);
            ensure!(is_new, "duplicate delivery");
        }
        Ok(())
    }

    fn validate_baseline(&self) -> Result<()> {
        ensure!(
            self.baseline_cache.len() <= BASELINE_CACHE_MAX,
            "invalid baseline cache size"
        );
        let mut cache_keys = BTreeSet::new();
        for entry in &self.baseline_cache {
            ensure!(
                !entry.key.is_empty()
                    && entry.key.len() <= BASELINE_KEY_BYTES_MAX
                    && !entry.key.chars().any(char::is_control)
                    && cache_keys.insert(entry.key.as_str())
                    && entry.failures.len() <= SUITE_FAILURES_MAX
                    && entry.failures.iter().all(|[a, b]| {
                        !a.is_empty()
                            && !b.is_empty()
                            && a.len() <= SUITE_FIELD_BYTES_MAX
                            && b.len() <= SUITE_FIELD_BYTES_MAX
                            && !a.chars().any(char::is_control)
                            && !b.chars().any(char::is_control)
                    }),
                "invalid baseline cache entry"
            );
        }
        Ok(())
    }

    fn validate_history(&self) -> Result<()> {
        ensure!(self.recent.len() <= HISTORY_MAX, "invalid history length");
        for ticket in self.recent.iter().map(|run| &run.ticket) {
            ensure!(
                ticket.id > 0 && ticket.id <= self.sequence,
                "invalid run id"
            );
            ensure!(
                matches!(ticket.base.head.len(), 40 | 64)
                    && ticket.base.head.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid base"
            );
        }
        Ok(())
    }

    pub fn baseline_entry(&self, key: &str) -> Option<&BaselineCacheEntry> {
        assert!(self.baseline_cache.len() <= BASELINE_CACHE_MAX);
        self.baseline_cache.iter().find(|entry| entry.key == key)
    }

    pub fn record_baseline(&mut self, key: String, failures: Vec<[String; 2]>, unparsed: bool) {
        let clean = failures.is_empty() && !unparsed;
        if clean {
            self.baseline = key.clone();
        } else if self.baseline == key {
            self.baseline.clear();
        }
        self.baseline_cache.retain(|entry| entry.key != key);
        self.baseline_cache.push(BaselineCacheEntry {
            key,
            failures,
            unparsed,
        });
        while self.baseline_cache.len() > BASELINE_CACHE_MAX {
            self.baseline_cache.remove(0);
        }
        let latest = self.baseline_cache.last().expect("baseline retained");
        assert!(self.baseline_cache.len() <= BASELINE_CACHE_MAX);
        assert_eq!(self.baseline_entry(&latest.key), Some(latest));
        assert!(latest.key.is_empty() || (self.baseline == latest.key) == clean);
    }

    pub fn record_flaky(&mut self, tests: Vec<String>) {
        self.flaky.retain(|known| !tests.contains(known));
        self.flaky.extend(tests);
        let extra = self.flaky.len().saturating_sub(FLAKY_MAX);
        self.flaky.drain(..extra);
        assert!(self.flaky.len() <= FLAKY_MAX);
        assert!(self.flaky.iter().all(|test| !test.is_empty()));
    }

    pub(crate) fn next_id(&mut self) -> Result<u64> {
        self.sequence = self.sequence.checked_add(1).context("run id exhausted")?;
        assert!(self.sequence > 0);
        assert!(self.recent.iter().all(|r| r.ticket.id < self.sequence));
        Ok(self.sequence)
    }

    pub(crate) fn save(&self, db: &Saving<'_>) -> Result<()> {
        self.validate()?;
        let record = database::record(self, STATE_BYTES_MAX)?;
        let saved = db.execute("INSERT OR REPLACE INTO state VALUES (1, ?1)", [record])?;
        assert_eq!(saved, 1);
        Ok(())
    }

    pub(crate) fn leave(&mut self, db: &Saving<'_>, id: u64, by: CutOff) -> Result<Record> {
        let run = journal::trace(db, id)?.context("missing trace")?;
        let ticket = run.run;
        assert!(run.outcome.is_none());
        let goes_on = next::cut_off(db, id, by)?;
        assert!(!goes_on || by != CutOff::Unpriced);
        if !goes_on || run.prior_attempts.len() >= journal::STAGES_MAX {
            return self.finish(db, ticket, Outcome::Interrupted);
        }
        journal::update(db, id, Trace::set_aside)?;
        self.save(db)?;
        let outcome = Outcome::Interrupted;
        Ok(Record { ticket, outcome })
    }

    pub(crate) fn finish(
        &mut self,
        db: &Saving<'_>,
        ticket: Ticket,
        outcome: Outcome,
    ) -> Result<Record> {
        assert!(ticket.id <= self.sequence);
        journal::update(db, ticket.id, |trace| trace.complete(outcome))?;
        if !matches!(outcome, Outcome::Interrupted | Outcome::Stale) {
            db.execute("DELETE FROM next WHERE run = ?1", [ticket.id])?;
        }
        if outcome != Outcome::Ready {
            self.waiting.settle(ticket.id);
        }
        if ticket.row.is_some() && ticket.bug.is_none() {
            line::settle(db, &ticket, outcome)?;
        }
        let record = Record { ticket, outcome };
        let id = record.ticket.id;
        self.recent.retain(|run| run.ticket.id != id);
        self.recent.insert(0, record.clone());
        self.recent.truncate(HISTORY_MAX);
        assert_eq!(self.recent.first().map(|run| run.ticket.id), Some(id));
        assert!(self.recent.iter().skip(1).all(|run| run.ticket.id != id));
        self.save(db)?;
        Ok(record)
    }
}
