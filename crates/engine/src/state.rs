use crate::Trace;
use crate::acceptance::Delivery;
use crate::database::{self, Saving};
use crate::git::{Base, Repo};
use crate::journal::{self, Late};
use crate::round::next::{self, Unfinished};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use symbiote_core::accept::{Phase, UNSETTLED_MAX};
use symbiote_core::{Action, Budget, Outcome, handover::Handover, schedule::retry_ms};
use tempfile::NamedTempFile;

pub(crate) const HISTORY_MAX: usize = 50;
pub const BASELINE_CACHE_MAX: usize = 20;
pub const SUITE_FAILURES_MAX: usize = 32;
pub const SUITE_FIELD_BYTES_MAX: usize = 256;
pub const REMOVED_CHECKS_MAX: usize = 32;
const BASELINE_KEY_BYTES_MAX: usize = 128;
pub(crate) const REASON_BYTES_MAX: usize = 2400;
const FLAKY_MAX: usize = 64;
pub(crate) const STATE_BYTES_MAX: usize = 2 * 1024 * 1024;
const WORKERS_MAX: usize = 16;
const LOCK_LOOKS_MAX: u32 = 50;
const LOCK_LOOK: Duration = Duration::from_millis(20);
const _: () = {
    assert!(WORKERS_MAX <= HISTORY_MAX);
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
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Intent {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<symbiote_core::Lens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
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
    pub revision: String,
    pub cursor: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<Intent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Delivery>,
    #[serde(default, skip_serializing_if = "Handover::is_empty")]
    pub waiting: Handover,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<Unfinished>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes_break: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_checks: Vec<String>,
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
        let jobs: Vec<_> = state.jobs.iter().map(|job| job.ticket.id).collect();
        let fixes: Vec<_> = state.open_fixes().map(|fix| fix.id).collect();
        if jobs.len() + fixes.len() > 0 {
            self.change(|db| {
                for id in &jobs {
                    state.leave(db, *id, None)?;
                }
                for id in &fixes {
                    if journal::close_late(db, *id, Late::Recheck)? {
                        next::cut_off(db, *id)?;
                    }
                }
                Ok(())
            })?;
        }
        assert!(state.jobs.is_empty());
        assert!(jobs.len() <= WORKERS_MAX);
        Ok(jobs)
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
            self.jobs.len() <= WORKERS_MAX
                && self.queue.len().saturating_add(self.jobs.len()) <= HISTORY_MAX
                && self.waiting.len() <= HISTORY_MAX
                && self.waiting.ids().all(|id| id <= self.sequence)
                && self.asks.len() <= HISTORY_MAX
                && self.asks.iter().all(|ask| ask.id <= self.sequence)
                && self.changes.len() <= crate::project::FILES_MAX
                && self.changes_break.len() <= crate::project::FILES_MAX
                && self.removed_checks.len() <= REMOVED_CHECKS_MAX
                && self.flaky.len() <= FLAKY_MAX,
            "invalid queue size"
        );
        let mut fixes = BTreeSet::new();
        for job in self.open_fixes() {
            job.validate()?;
            let is_new = job.id <= self.sequence && fixes.insert(job.id);
            ensure!(is_new, "duplicate delivery");
        }
        let workers: BTreeSet<_> = self.jobs.iter().map(|job| job.ticket.id).collect();
        ensure!(workers.len() == self.jobs.len(), "two workers on one run");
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
        for ticket in self
            .recent
            .iter()
            .map(|r| &r.ticket)
            .chain(self.jobs.iter().map(|r| &r.ticket))
        {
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

    fn due(&mut self, lens: symbiote_core::Lens) -> &mut Vec<String> {
        let files = match lens {
            symbiote_core::Lens::Guards => &mut self.changes,
            symbiote_core::Lens::Break => &mut self.changes_break,
        };
        assert!(files.len() <= crate::project::FILES_MAX);
        assert!(!files.iter().any(String::is_empty));
        files
    }

    pub(crate) fn is_due(&mut self, lens: symbiote_core::Lens, target: &str) -> bool {
        assert!(!target.is_empty());
        self.due(lens).iter().any(|path| path == target)
    }

    pub(crate) fn put_back(&mut self, lens: symbiote_core::Lens, target: &str) {
        if !self.is_due(lens, target) {
            self.due(lens).push(target.to_owned());
        }
        assert!(self.is_due(lens, target));
        assert!(self.due(lens).len() <= crate::project::FILES_MAX);
    }

    pub(crate) fn looked_at(&mut self, lens: symbiote_core::Lens, target: &str) {
        let known = self.due(lens).len();
        self.due(lens).retain(|path| path != target);
        assert!(!self.is_due(lens, target));
        assert!(self.due(lens).len() <= known);
    }

    pub(crate) fn busy_files(&self) -> impl Iterator<Item = &String> {
        assert!(self.jobs.len() <= WORKERS_MAX);
        let is_placed = |job: &&Intent| job.action != Action::Discover;
        assert!(
            self.jobs
                .iter()
                .filter(is_placed)
                .all(|job| !job.ticket.target.is_empty())
        );
        self.jobs
            .iter()
            .filter(is_placed)
            .map(|job| &job.ticket.target)
    }

    pub fn record_flaky(&mut self, tests: Vec<String>) {
        self.flaky.retain(|known| !tests.contains(known));
        self.flaky.extend(tests);
        let extra = self.flaky.len().saturating_sub(FLAKY_MAX);
        self.flaky.drain(..extra);
        assert!(self.flaky.len() <= FLAKY_MAX);
        assert!(self.flaky.iter().all(|test| !test.is_empty()));
    }

    pub fn idle(&self) -> Result<()> {
        ensure!(
            self.jobs.is_empty() && self.queue.is_empty(),
            "work pending"
        );
        if let Some(job) = self.deliveries().next() {
            anyhow::bail!(
                "GitHub review {} pending, resume it with review --apply",
                job.id
            )
        }
        Ok(())
    }

    pub(crate) fn next_id(&mut self) -> Result<u64> {
        self.sequence = self.sequence.checked_add(1).context("run id exhausted")?;
        assert!(self.sequence > 0);
        assert!(self.recent.iter().all(|r| r.ticket.id < self.sequence));
        assert!(self.jobs.iter().all(|j| j.ticket.id < self.sequence));
        Ok(self.sequence)
    }

    pub(crate) fn reserve(&mut self, plan: &crate::Plan, ticket: &Ticket, is_known: bool) {
        assert_eq!(ticket.id, self.sequence);
        assert_eq!(ticket.target, plan.target);
        assert!(!ticket.target.is_empty());
        if is_known {
            return;
        }
        assert!(plan.targets > 0);
        self.changes.clone_from(&plan.changes);
        self.changes_break.clone_from(&plan.changes_break);
        if let Some(removed) = &plan.removed_checks {
            self.removed_checks.clone_from(removed);
        }
        self.looked_at(plan.lens, &plan.target);
        self.revision = plan.key();
        self.cursor = (plan.cursor + 1) % plan.targets;
        assert!(self.cursor < plan.targets);
    }

    pub(crate) fn save(&self, db: &Saving<'_>) -> Result<()> {
        self.validate()?;
        let record = database::record(self, STATE_BYTES_MAX)?;
        let saved = db.execute("INSERT OR REPLACE INTO state VALUES (1, ?1)", [record])?;
        assert_eq!(saved, 1);
        Ok(())
    }

    pub(crate) fn begin(&mut self, db: &Saving<'_>, job: Intent) -> Result<()> {
        assert!(job.ticket.proposal.is_none());
        assert_ne!(job.action, Action::Plan);
        journal::update(db, job.ticket.id, |trace| trace.begin(job.action))?;
        self.take(db, job)
    }

    pub(crate) fn take(&mut self, db: &Saving<'_>, job: Intent) -> Result<()> {
        assert!((1..=self.sequence).contains(&job.ticket.id));
        self.jobs.retain(|known| known.ticket.id != job.ticket.id);
        self.jobs.push(job);
        assert!(self.jobs.len() <= WORKERS_MAX);
        self.save(db)
    }

    pub(crate) fn drop_job(&mut self, id: u64) -> Result<()> {
        assert!(id > 0);
        let known = self.jobs.len();
        self.jobs.retain(|job| job.ticket.id != id);
        ensure!(self.jobs.len() < known, "lost job");
        assert_eq!(self.jobs.len() + 1, known);
        Ok(())
    }

    pub(crate) fn ask(&mut self, db: &Saving<'_>, job: Intent, is_kept: bool) -> Result<u64> {
        assert_eq!(job.action, Action::Hunt);
        let id = job.ticket.id;
        if is_kept && !self.asks.iter().any(|ask| ask.id == id) {
            self.asks.push(Unfinished {
                id,
                ..Unfinished::default()
            });
            let extra = self.asks.len().saturating_sub(HISTORY_MAX);
            self.asks.drain(..extra);
        }
        assert!(self.asks.len() <= HISTORY_MAX);
        assert!(!is_kept || self.asks.iter().any(|ask| ask.id == id));
        let mut begun = 0;
        journal::update(db, id, |trace| {
            begun = trace.begin_late(job.action)?;
            Ok(())
        })?;
        assert!(begun > 0);
        self.take(db, job)?;
        Ok(begun)
    }

    pub(crate) fn due_question(&self, now: u64) -> Option<u64> {
        assert!(self.asks.len() <= HISTORY_MAX);
        assert!(self.jobs.len() <= WORKERS_MAX);
        let is_running = |id| self.jobs.iter().any(|job| job.ticket.id == id);
        let mut due = self.asks.iter().filter(|ask| ask.after_ms <= now);
        due.find(|ask| !is_running(ask.id)).map(|ask| ask.id)
    }

    pub(crate) fn ask_later(&mut self, id: u64, now: Option<u64>) {
        assert!(id > 0);
        let Some(place) = self.asks.iter().position(|ask| ask.id == id) else {
            return;
        };
        let ask = &mut self.asks[place];
        ask.cut_offs += 1;
        assert!(ask.cut_offs > 0);
        match retry_ms(ask.cut_offs) {
            Some(wait_ms) => ask.after_ms = now.map_or(0, |now| now + wait_ms),
            None => drop(self.asks.remove(place)),
        }
    }

    pub(crate) fn answered(&mut self, id: u64) {
        assert!((1..=self.sequence).contains(&id));
        self.asks.retain(|ask| ask.id != id);
        assert!(self.asks.iter().all(|ask| ask.id != id));
    }

    pub(crate) fn leave(&mut self, db: &Saving<'_>, id: u64, now: Option<u64>) -> Result<Record> {
        self.drop_job(id)?;
        let run = journal::trace(db, id)?.context("missing trace")?;
        let ticket = run.run;
        if let Some(outcome) = run.outcome {
            journal::close_late(db, id, Late::Question)?;
            self.ask_later(id, now);
            self.save(db)?;
            return Ok(Record { ticket, outcome });
        }
        let cut_offs = next::cut_off(db, id)?;
        let cut_offs = cut_offs.filter(|_| run.prior_attempts.len() < journal::STAGES_MAX);
        let Some(wait_ms) = cut_offs.and_then(retry_ms) else {
            return self.finish(db, ticket, Outcome::Interrupted);
        };
        assert!(wait_ms > 0);
        journal::update(db, id, Trace::set_aside)?;
        let sql = "UPDATE next SET after_ms = ?2 WHERE run = ?1";
        let saved = db.execute(sql, (id, now.map_or(0, |now| now + wait_ms)))?;
        assert_eq!(saved, 1);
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
        if outcome == Outcome::Interrupted && ticket.bug.is_none() {
            self.look_again(db, ticket.id)?;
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
