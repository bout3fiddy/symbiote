use crate::acceptance::Delivery;
use crate::git::{Base, Repo};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;
use symbiote_core::{Action, Budget, Outcome, accept::Phase, handover::Handover};
use tempfile::NamedTempFile;

pub(crate) const HISTORY_MAX: usize = 50;
pub const BASELINE_CACHE_MAX: usize = 20;
pub const SUITE_FAILURES_MAX: usize = 32;
pub const SUITE_FIELD_BYTES_MAX: usize = 256;
pub const PROVEN_MAX: usize = 32;
pub const PROVEN_ATTEMPT: u32 = 4;
pub const PROVEN_ATTEMPTS_MAX: u32 = 3 * PROVEN_ATTEMPT;
pub const SIM_CLAIMS_MAX: usize = 16;
pub const SIBLING_SEEDS_MAX: usize = 16;
pub const REMOVED_CHECKS_MAX: usize = 32;
const BASELINE_KEY_BYTES_MAX: usize = 128;
const PROVEN_TITLE_BYTES_MAX: usize = 160;
pub(crate) const PROVEN_FAILURE_BYTES_MAX: usize = 2400;
pub(crate) const SIBLING_SUMMARY_BYTES_MAX: usize = 400;
pub(crate) const SIBLING_SYMBOLS_MAX: usize = 8;
const MUTANTS_MAX: usize = 128;
const FLAKY_MAX: usize = 64;
const SIM_LEDGER_BYTES_MAX: usize = 65536;
const STATE_BYTES_MAX: u64 = 2 * 1024 * 1024;
const WORKERS_MAX: usize = 16;
const SAVED_ATTEMPTS_MAX: u32 = 16;
const _: () = {
    assert!(WORKERS_MAX <= HISTORY_MAX);
    assert!(PROVEN_ATTEMPTS_MAX <= SAVED_ATTEMPTS_MAX);
    assert!(MUTANTS_MAX * 43 < SIM_LEDGER_BYTES_MAX);
    assert!(SIM_CLAIMS_MAX * crate::PROBE_BYTES_MAX < STATE_BYTES_MAX as usize);
    assert!(
        BASELINE_CACHE_MAX * SUITE_FAILURES_MAX * 2 * SUITE_FIELD_BYTES_MAX
            < STATE_BYTES_MAX as usize
    );
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SiblingSeed {
    pub source_target: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub lens: symbiote_core::Lens,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SimClaim {
    pub seed: u64,
    pub steps: u64,
    pub runtime: crate::Runtime,
    pub target: String,
    pub claim: symbiote_core::Claim,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finder: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProvenBug {
    pub id: u64,
    pub base: Base,
    pub runtime: crate::Runtime,
    pub target: String,
    pub title: String,
    pub fingerprint: String,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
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
    #[serde(default)]
    pub(crate) visited: std::collections::BTreeSet<usize>,
    pub active: Option<Intent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<Intent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Delivery>,
    #[serde(default, skip_serializing_if = "Handover::is_empty")]
    pub waiting: Handover,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes_break: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_checks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proven: Vec<ProvenBug>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sim_claims: Vec<SimClaim>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_seeds: Vec<SiblingSeed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky: Vec<String>,
    #[serde(default)]
    pub suspended: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<Delivery>,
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
        file.try_lock()
            .context("another controller owns this checkout")?;
        Ok(file)
    }

    pub fn running(&self) -> Result<bool> {
        let path = self.state_dir.join("controller.lock");
        if !path.try_exists()? {
            return Ok(false);
        }
        let file = File::options().write(true).open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(err) => Err(err.into()),
        }
    }
    pub fn lease(&self) -> Result<File> {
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
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let outstanding = state.jobs.len() + usize::from(state.active.is_some());
        let mut closed = Vec::with_capacity(outstanding);
        if let Some(intent) = &state.active {
            ensure!(
                !matches!(intent.action, Action::Publish | Action::Land),
                "reconcile uncertain write before restart"
            );
        }
        while let Some(intent) = state.active.take().or_else(|| state.jobs.pop()) {
            let id = intent.ticket.id;
            ensure!(intent.ticket.proposal.is_none(), "unexpected proposal");
            state.finish_inner(self, intent.ticket, Outcome::Interrupted, true)?;
            assert!(!closed.contains(&id));
            closed.push(id);
            assert_eq!(closed.len() + state.jobs.len(), outstanding);
        }
        for job in state.open_fixes() {
            self.close_recheck(job.id)?;
        }
        assert_eq!(closed.len(), outstanding);
        assert!(state.active.is_none());
        assert!(state.jobs.is_empty());
        Ok(closed)
    }
    pub fn state(&self) -> Result<State> {
        let path = self.state_dir.join("state.json");
        match File::open(path) {
            Ok(file) => {
                ensure!(
                    file.metadata()?.len() <= STATE_BYTES_MAX,
                    "state exceeds limit"
                );
                let state: State = serde_json::from_reader(file).context("invalid state")?;
                state.validate()?;
                Ok(state)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, state: &State) -> Result<()> {
        state.validate()?;
        let data = serde_json::to_vec_pretty(state)?;
        ensure!(data.len() as u64 <= STATE_BYTES_MAX, "state exceeds limit");
        atomic(&self.state_dir, "state.json", &data)
    }

    pub fn acknowledge(&self, id: u64) -> Result<Record> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let active = state.active.take().context("no interrupted run")?;
        let ticket = active.ticket;
        ensure!(id == ticket.id, "interrupted run is {}", ticket.id);
        let outcome = match &ticket.proposal {
            Some(p)
                if active.action == Action::Land
                    && self.base()?
                        == (Base {
                            head: p.commit.clone(),
                            branch: ticket.base.branch.clone(),
                        }) =>
            {
                Outcome::Landed
            }
            Some(_) => Outcome::Ready,
            None => Outcome::Interrupted,
        };
        assert_eq!(outcome == Outcome::Interrupted, ticket.proposal.is_none());
        assert!(outcome != Outcome::Landed || active.action == Action::Land);
        state.finish_inner(self, ticket, outcome, true)
    }

    pub fn land_run(&self, id: u64) -> Result<Record> {
        let _lock = self.lock()?;
        ensure!(
            !self.automatic()?,
            "automatic GitHub delivery requires the configured checks"
        );
        let mut state = self.state()?;
        state.idle()?;
        let inventory = self.discover(None)?;
        ensure!(
            !inventory.guidance.proposals_only,
            "policy requires proposals only"
        );
        let ticket = self.land_ticket(id, &inventory)?;
        assert_eq!(ticket.id, id);
        let commit = &ticket.proposal.as_ref().context("missing proposal")?.commit;
        ensure!(
            self.base()? == ticket.base,
            "base changed, leaving the proposal on its branch"
        );
        ensure!(self.clean()?, "checkout has local changes");
        ensure!(self.upstream_current()?, "remote branch changed");
        ensure!(ticket.id <= state.sequence, "run outside history");
        state.begin(self, &ticket, Action::Land)?;
        assert_eq!(state.active.as_ref().map(|j| j.action), Some(Action::Land));
        assert!(state.delivery.is_none());
        let result = self.land(&ticket.base, commit);
        self.measured(&ticket, Default::default(), result.as_ref().map(|_| None))?;
        result?;
        let _ = self.record_simulation_mutant(commit);
        state.finish(self, ticket, Outcome::Landed)
    }

    fn land_ticket(&self, id: u64, inventory: &crate::Inventory) -> Result<Ticket> {
        let run = self.trace(id)?.context("missing trace")?;
        let info = self.inspect(id, true)?;
        crate::acceptance::validate(&run, &info["evidence"]["candidate"])?;
        ensure!(run.clean_suite(), "clean project checks required to land");
        let regression = inventory.guidance.retain_regression
            && run
                .runtime
                .zip(run.fingerprint.as_deref())
                .is_some_and(|(rt, hash)| {
                    inventory
                        .regression_path(rt, &run.run.target, hash)
                        .is_some_and(|expected| run.changed.last() == Some(&expected))
                });
        ensure!(
            !run.changed.is_empty()
                && run.changed.len() <= inventory.guidance.max_files + usize::from(regression)
                && run
                    .changed
                    .iter()
                    .enumerate()
                    .all(|(index, p)| inventory.guidance.selected(p)
                        || inventory.guidance.is_hardening(p)
                        || (!inventory.guidance.hardening_paths.is_empty()
                            && run.runtime.is_some_and(|rt| inventory.is_test_path(rt, p))
                            && inventory.guidance.readable(p))
                        || (regression
                            && index + 1 == run.changed.len()
                            && inventory.guidance.permits(p))),
            "repair outside current policy"
        );
        Ok(run.run)
    }

    pub fn record_simulation_mutant(&self, sha: &str) -> Result<()> {
        if !(sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Ok(());
        }
        let path = self.state_dir.join("simulation.json");
        if !path.try_exists()? || !path.symlink_metadata()?.is_file() {
            return Ok(());
        }
        let raw = crate::learning::bounded(&path, SIM_LEDGER_BYTES_MAX)?;
        let mut doc: serde_json::Value = serde_json::from_slice(&raw)?;
        let roots = doc["support_roots"].as_array().cloned().unwrap_or_default();
        let parent = format!("{sha}^");
        let files = self.git(&["diff", "--no-renames", "--name-only", "-z", &parent, sha])?;
        let is_covered = files.split_terminator('\0').any(|file| {
            let mut roots = roots.iter().filter_map(serde_json::Value::as_str);
            roots.any(|root| root.ends_with('/') && file.starts_with(root))
        });
        if !roots.is_empty() && !is_covered {
            return Ok(());
        }
        let Some(obj) = doc.as_object_mut() else {
            return Ok(());
        };
        let entry = obj
            .entry("mutants".to_owned())
            .or_insert_with(|| serde_json::json!([]));
        let Some(list) = entry.as_array_mut() else {
            return Ok(());
        };
        if list.iter().any(|v| v.as_str() == Some(sha)) {
            return Ok(());
        }
        list.push(serde_json::Value::String(sha.to_owned()));
        while list.len() > MUTANTS_MAX {
            list.remove(0);
        }
        assert!(list.len() <= MUTANTS_MAX);
        assert_eq!(list.last().and_then(|v| v.as_str()), Some(sha));
        let bytes = serde_json::to_vec(&doc)?;
        if bytes.len() <= SIM_LEDGER_BYTES_MAX {
            atomic(&self.state_dir, "simulation.json", &bytes)?;
        }
        Ok(())
    }
}

impl State {
    fn validate(&self) -> Result<()> {
        self.validate_jobs()?;
        self.validate_baseline()?;
        self.validate_proven()?;
        self.validate_seeds()?;
        self.validate_history()
    }

    fn validate_jobs(&self) -> Result<()> {
        ensure!(
            self.delivery.is_some() || self.queue.is_empty(),
            "orphaned queue"
        );
        if let Some(job) = &self.landing {
            let next = self.delivery.as_ref().map(|next| &next.phase);
            ensure!(
                matches!(job.phase, Phase::Monitoring(_))
                    && !matches!(next, Some(Phase::Monitoring(_))),
                "two landings"
            );
        }
        let mut ids = std::collections::BTreeSet::new();
        if let Some(active) = &self.active {
            ids.insert(active.ticket.id);
        }
        ensure!(
            self.jobs.len() <= WORKERS_MAX
                && self.queue.len().saturating_add(self.jobs.len()) <= HISTORY_MAX
                && self.waiting.len() <= HISTORY_MAX
                && self.waiting.ids().all(|id| id <= self.sequence)
                && self.changes.len() <= crate::project::FILES_MAX
                && self.changes_break.len() <= crate::project::FILES_MAX
                && self.removed_checks.len() <= REMOVED_CHECKS_MAX
                && self.flaky.len() <= FLAKY_MAX,
            "invalid queue size"
        );
        for job in self.deliveries().chain(&self.queue) {
            job.validate()?;
        }
        for job in self.open_fixes() {
            ensure!(
                job.id <= self.sequence && ids.insert(job.id),
                "duplicate delivery"
            );
        }
        for task in &self.jobs {
            ensure!(
                !matches!(task.action, Action::Publish | Action::Land)
                    && ids.insert(task.ticket.id),
                "invalid worker"
            );
        }
        Ok(())
    }

    fn validate_baseline(&self) -> Result<()> {
        ensure!(
            self.baseline_cache.len() <= BASELINE_CACHE_MAX,
            "invalid baseline cache size"
        );
        let mut cache_keys = std::collections::BTreeSet::new();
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

    fn validate_proven(&self) -> Result<()> {
        ensure!(
            self.proven.len() <= PROVEN_MAX,
            "invalid proven backlog size"
        );
        let mut proven_keys = std::collections::BTreeSet::new();
        for item in &self.proven {
            ensure!(
                item.id > 0
                    && item.id <= self.sequence
                    && matches!(item.base.head.len(), 40 | 64)
                    && item.base.head.bytes().all(|b| b.is_ascii_hexdigit())
                    && !item.target.is_empty()
                    && item.target.len() <= 512
                    && !item.title.is_empty()
                    && item.title.len() <= PROVEN_TITLE_BYTES_MAX
                    && !item.title.chars().any(char::is_control)
                    && item.fingerprint.len() == 64
                    && item.fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
                    && proven_keys.insert(item.fingerprint.as_str())
                    && item.attempts > 0
                    && item.attempts <= SAVED_ATTEMPTS_MAX
                    && item
                        .last_failure
                        .as_ref()
                        .is_none_or(|f| f.len() <= PROVEN_FAILURE_BYTES_MAX),
                "invalid proven backlog entry"
            );
        }
        Ok(())
    }

    fn validate_seeds(&self) -> Result<()> {
        ensure!(
            self.sim_claims.len() <= SIM_CLAIMS_MAX,
            "invalid simulator claim queue size"
        );
        for item in &self.sim_claims {
            ensure!(
                (1..=500).contains(&item.steps)
                    && !item.target.is_empty()
                    && item.target.len() <= 512
                    && item.claim.existing.is_none()
                    && !item.claim.title.trim().is_empty()
                    && item.claim.title.len() <= PROVEN_TITLE_BYTES_MAX
                    && !item.claim.title.chars().any(char::is_control)
                    && !item.claim.probe.trim().is_empty()
                    && item.claim.probe.len() <= crate::PROBE_BYTES_MAX,
                "invalid simulator claim entry"
            );
        }
        ensure!(
            self.sibling_seeds.len() <= SIBLING_SEEDS_MAX,
            "invalid sibling seed queue size"
        );
        for seed in &self.sibling_seeds {
            ensure!(
                !seed.source_target.is_empty()
                    && seed.source_target.len() <= 512
                    && !seed.title.is_empty()
                    && seed.title.len() <= PROVEN_TITLE_BYTES_MAX
                    && !seed.title.chars().any(char::is_control)
                    && seed.rule_id.as_ref().is_none_or(|r| !r.is_empty()
                        && r.len() <= 64
                        && !r.chars().any(char::is_control))
                    && seed
                        .summary
                        .as_ref()
                        .is_none_or(|s| s.len() <= SIBLING_SUMMARY_BYTES_MAX)
                    && seed.symbols.len() <= SIBLING_SYMBOLS_MAX
                    && seed.symbols.iter().all(|s| !s.is_empty()
                        && s.len() <= 48
                        && !s.chars().any(char::is_control)),
                "invalid sibling seed entry"
            );
        }
        Ok(())
    }

    fn validate_history(&self) -> Result<()> {
        ensure!(self.recent.len() <= HISTORY_MAX, "invalid history length");
        ensure!(
            self.visited
                .last()
                .is_none_or(|i| *i < crate::project::FILES_MAX),
            "invalid visit index"
        );
        for ticket in self
            .recent
            .iter()
            .map(|r| &r.ticket)
            .chain(self.active.iter().chain(&self.jobs).map(|r| &r.ticket))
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

    pub fn record_proven(&mut self, mut bug: ProvenBug) {
        if let Some(pos) = self
            .proven
            .iter()
            .position(|existing| existing.fingerprint == bug.fingerprint)
        {
            let prior = self.proven.remove(pos);
            bug.attempts = (prior.attempts + bug.attempts).min(SAVED_ATTEMPTS_MAX);
            assert!(prior.attempts >= SAVED_ATTEMPTS_MAX || bug.attempts > prior.attempts);
        }
        self.proven.push(bug);
        while self.proven.len() > PROVEN_MAX {
            self.proven.remove(0);
        }
        assert!(self.proven.len() <= PROVEN_MAX);
        let last = self.proven.last().expect("latest proof retained");
        assert_eq!(
            self.proven
                .iter()
                .filter(|b| b.fingerprint == last.fingerprint)
                .count(),
            1
        );
    }

    pub fn clear_proven(&mut self, fingerprint: &str) {
        let count = self.proven.len();
        self.proven.retain(|item| item.fingerprint != fingerprint);
        assert!(self.proven.len() <= count);
        assert!(self.proven.iter().all(|b| b.fingerprint != fingerprint));
    }

    pub(crate) fn due(&mut self, lens: symbiote_core::Lens) -> &mut Vec<String> {
        let files = match lens {
            symbiote_core::Lens::Guards => &mut self.changes,
            symbiote_core::Lens::Break => &mut self.changes_break,
        };
        assert!(files.len() <= crate::project::FILES_MAX);
        assert!(!files.iter().any(String::is_empty));
        files
    }

    pub(crate) fn put_back(&mut self, lens: symbiote_core::Lens, target: &str) {
        let files = self.due(lens);
        if !files.iter().any(|path| path == target) {
            files.push(target.to_owned());
        }
        assert!(!target.is_empty());
        assert!(files.len() <= crate::project::FILES_MAX);
    }

    pub fn push_sim_claim(&mut self, item: SimClaim) {
        self.sim_claims
            .retain(|existing| !(existing.seed == item.seed && existing.runtime == item.runtime));
        self.sim_claims.push(item);
        while self.sim_claims.len() > SIM_CLAIMS_MAX {
            self.sim_claims.remove(0);
        }
        let last = self.sim_claims.last().expect("latest claim retained");
        assert!(self.sim_claims.len() <= SIM_CLAIMS_MAX);
        assert_eq!(
            self.sim_claims
                .iter()
                .filter(|c| c.seed == last.seed && c.runtime == last.runtime)
                .count(),
            1
        );
    }

    pub fn clear_sim_claim(&mut self, seed: u64) {
        self.sim_claims.retain(|item| item.seed != seed);
        assert!(self.sim_claims.iter().all(|c| c.seed != seed));
    }

    pub fn record_sibling_seed(&mut self, seed: SiblingSeed) {
        self.sibling_seeds.retain(|existing| {
            !(existing.source_target == seed.source_target && existing.title == seed.title)
        });
        self.sibling_seeds.push(seed);
        while self.sibling_seeds.len() > SIBLING_SEEDS_MAX {
            self.sibling_seeds.remove(0);
        }
        let last = self.sibling_seeds.last().expect("latest sibling retained");
        assert!(self.sibling_seeds.len() <= SIBLING_SEEDS_MAX);
        assert_eq!(
            self.sibling_seeds
                .iter()
                .filter(|s| s.source_target == last.source_target && s.title == last.title)
                .count(),
            1
        );
    }

    pub fn record_flaky(&mut self, tests: Vec<String>) {
        self.flaky.retain(|known| !tests.contains(known));
        self.flaky.extend(tests);
        let extra = self.flaky.len().saturating_sub(FLAKY_MAX);
        self.flaky.drain(..extra);
        assert!(self.flaky.len() <= FLAKY_MAX);
        assert!(self.flaky.iter().all(|test| !test.is_empty()));
    }

    pub fn deliveries(&self) -> impl Iterator<Item = &Delivery> {
        assert!(
            self.landing
                .as_ref()
                .is_none_or(|job| matches!(job.phase, Phase::Monitoring(_)))
        );
        assert!(self.delivery.is_some() || self.queue.is_empty());
        self.landing.iter().chain(&self.delivery)
    }

    pub fn open_fixes(&self) -> impl Iterator<Item = &Delivery> {
        let queued = self.queue.iter();
        self.deliveries().chain(queued).flat_map(Delivery::members)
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
        if let Some(work) = &self.active {
            anyhow::bail!(
                "run {} interrupted at {:?}. Inspect status, then use symbiote acknowledge {}",
                work.ticket.id,
                work.action,
                work.ticket.id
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
        assert!(self.active.iter().all(|a| a.ticket.id == ticket.id));
        self.changes.clone_from(&plan.changes);
        self.changes_break.clone_from(&plan.changes_break);
        if let Some(removed) = &plan.removed_checks {
            self.removed_checks.clone_from(removed);
        }
        if !is_known {
            let waiting = self.due(plan.lens);
            waiting.retain(|p| p != &plan.target);
            assert!(!waiting.contains(&plan.target));
            if plan.reset_visits {
                self.visited.clear();
            }
            self.visited.insert(plan.visit);
            self.revision = plan.key();
            self.cursor = (plan.cursor + 1) % plan.targets;
            assert!(self.cursor < plan.targets);
            assert!(self.visited.contains(&plan.visit));
        }
        self.active = Some(Intent {
            ticket: ticket.clone(),
            action: Action::Plan,
            lens: Some(plan.lens),
            model: plan.hunter_model.clone(),
        });
    }

    pub(crate) fn park(&mut self, id: u64) -> Result<()> {
        let intent = self.active.take().context("missing worker intent")?;
        assert_eq!(intent.ticket.id, id);
        assert!(!matches!(intent.action, Action::Publish | Action::Land));
        assert!(self.jobs.iter().all(|j| j.ticket.id != id));
        self.jobs.push(intent);
        assert!(self.jobs.len() <= WORKERS_MAX);
        assert!(self.active.is_none());
        Ok(())
    }

    pub(crate) fn unpark(&mut self, ticket: &Ticket, action: Action) -> Result<()> {
        ensure!(self.active.is_none(), "unexpected pending operation");
        let is_parked = |j: &Intent| j.ticket.id == ticket.id;
        let index = self.jobs.iter().position(is_parked).context("lost job")?;
        ensure!(ticket.id <= self.sequence, "lost worker sequence");
        let resumed = self.jobs.remove(index);
        ensure!(
            resumed.action == action
                && resumed.ticket.base == ticket.base
                && resumed.ticket.target == ticket.target,
            "worker ticket changed"
        );
        assert!(self.jobs.iter().all(|j| j.ticket.id != ticket.id));
        assert!(self.jobs.len() < WORKERS_MAX);
        self.active = Some(resumed);
        Ok(())
    }

    pub(crate) fn begin(&mut self, repo: &Repo, ticket: &Ticket, action: Action) -> Result<()> {
        self.begin_with(repo, ticket, action, None, None)
    }

    pub(crate) fn begin_with(
        &mut self,
        repo: &Repo,
        ticket: &Ticket,
        action: Action,
        lens: Option<symbiote_core::Lens>,
        model: Option<String>,
    ) -> Result<()> {
        assert!(
            self.active
                .as_ref()
                .is_none_or(|a| a.ticket.id == ticket.id)
        );
        assert!(self.jobs.iter().all(|j| j.ticket.id != ticket.id));
        assert!(action != Action::Land || ticket.proposal.is_some());
        self.active = Some(Intent {
            ticket: ticket.clone(),
            action,
            lens,
            model,
        });
        repo.save(self)?;
        repo.dispatch(ticket, action)
    }

    pub(crate) fn finish(
        &mut self,
        repo: &Repo,
        ticket: Ticket,
        outcome: Outcome,
    ) -> Result<Record> {
        self.finish_inner(repo, ticket, outcome, false)
    }

    fn finish_inner(
        &mut self,
        repo: &Repo,
        ticket: Ticket,
        outcome: Outcome,
        reconciled: bool,
    ) -> Result<Record> {
        ensure!(
            self.active
                .as_ref()
                .is_none_or(|a| a.ticket.id == ticket.id),
            "different active operation"
        );
        ensure!(
            self.jobs.iter().all(|j| j.ticket.id != ticket.id),
            "run still in flight"
        );
        repo.complete(&ticket, outcome, reconciled)?;
        self.active = None;
        if outcome != Outcome::Ready {
            self.waiting.settle(ticket.id);
        }
        if outcome == Outcome::Interrupted {
            repo.reopen(self, &ticket, outcome)?;
        }
        let record = Record { ticket, outcome };
        self.recent.retain(|r| r.ticket.id != record.ticket.id);
        self.recent.insert(0, record.clone());
        self.recent.truncate(HISTORY_MAX);
        assert_eq!(
            self.recent.first().map(|r| r.ticket.id),
            Some(record.ticket.id)
        );
        assert_eq!(self.recent.first().map(|r| r.outcome), Some(outcome));
        assert!(
            self.recent
                .iter()
                .skip(1)
                .all(|r| r.ticket.id != record.ticket.id)
        );
        assert!(self.active.is_none());
        assert!(self.recent.len() <= HISTORY_MAX);
        repo.save(self)?;
        Ok(record)
    }
}
