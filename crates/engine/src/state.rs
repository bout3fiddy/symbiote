use crate::git::{Base, Repo};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;
use symbiote_core::{Action, Budget, Outcome};
use tempfile::NamedTempFile;

pub(crate) const HISTORY_MAX: usize = 50;
pub const BASELINE_CACHE_MAX: usize = 20;
pub const SUITE_FAILURES_MAX: usize = 32;
pub const SUITE_FIELD_BYTES_MAX: usize = 256;
pub const PROVEN_MAX: usize = 32;
pub const PROVEN_ATTEMPTS_MAX: u32 = 3;
pub const SIM_CLAIMS_MAX: usize = 16;
pub const SIBLING_SEEDS_MAX: usize = 16;
pub const REMOVED_CHECKS_MAX: usize = 32;
const BASELINE_KEY_BYTES_MAX: usize = 128;
const PROVEN_TITLE_BYTES_MAX: usize = 160;
const PROVEN_FAILURE_BYTES_MAX: usize = 1200;
const SIBLING_SUMMARY_BYTES_MAX: usize = 400;
const SIBLING_SYMBOLS_MAX: usize = 8;
const MUTANTS_MAX: usize = 128;
const SIM_LEDGER_BYTES_MAX: usize = 65536;
const STATE_BYTES_MAX: u64 = 2 * 1024 * 1024;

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
    pub queue: Vec<crate::acceptance::Delivery>,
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
    #[serde(default)]
    pub suspended: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::acceptance::Delivery>,
    pub recent: Vec<Record>,
}

pub fn atomic(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name))?;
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
        let mut closed = Vec::new();
        if let Some(intent) = &state.active {
            ensure!(
                !matches!(
                    intent.action,
                    Action::Publish | Action::Consult | Action::Land
                ),
                "reconcile uncertain write before restart"
            );
        }
        while let Some(intent) = state.active.take().or_else(|| state.jobs.pop()) {
            let id = intent.ticket.id;
            ensure!(intent.ticket.proposal.is_none(), "unexpected proposal");
            if !intent.ticket.target.is_empty() && !state.changes.contains(&intent.ticket.target) {
                state.changes.push(intent.ticket.target.clone());
            }
            state.finish_inner(self, intent.ticket, Outcome::Interrupted, true)?;
            closed.push(id);
        }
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
            !inventory.is_harness && !inventory.guidance.proposals_only,
            "policy requires proposals only"
        );
        let ticket = if let Some(run) = self.trace(id)? {
            ensure!(
                run.outcome == Some(Outcome::Ready)
                    && run.feedback != Some(symbiote_core::Feedback::FalsePositive),
                "run is not ready"
            );
            let rt = run.runtime.unwrap_or(crate::Runtime::Custom);
            let pkg = if rt == crate::Runtime::Rust {
                inventory
                    .package_for(&run.run.target)
                    .map(std::borrow::ToOwned::to_owned)
            } else {
                None
            };
            let regression = inventory.guidance.retain_regression
                && rt != crate::Runtime::Custom
                && run.fingerprint.as_ref().is_some_and(|hash| {
                    crate::project::regression_path(rt, &run.run.target, hash, pkg.as_deref())
                        .is_some_and(|expected| run.changed.last() == Some(&expected))
                });
            ensure!(
                !run.changed.is_empty()
                    && run.changed.len() <= inventory.guidance.max_files + usize::from(regression)
                    && run.changed.iter().enumerate().all(|(index, p)| inventory
                        .guidance
                        .selected(p)
                        || inventory.guidance.is_hardening(p)
                        || (!inventory.guidance.hardening_paths.is_empty()
                            && inventory.is_test_path(rt, p)
                            && inventory.guidance.readable(p))
                        || (regression
                            && index + 1 == run.changed.len()
                            && inventory.guidance.permits(p))),
                "repair outside current policy"
            );
            run.run
        } else {
            let record = state
                .recent
                .iter()
                .find(|r| r.ticket.id == id)
                .context("unknown run")?;
            ensure!(
                record.outcome == Outcome::Ready
                    && inventory.guidance.selected(&record.ticket.target),
                "run is not ready"
            );
            record.ticket.clone()
        };
        let commit = &ticket.proposal.as_ref().context("missing proposal")?.commit;
        ensure!(
            self.base()? == ticket.base,
            "base changed, leaving the proposal on its branch"
        );
        ensure!(self.clean()?, "checkout has local changes");
        ensure!(self.upstream_current()?, "remote branch changed");
        state.begin(self, &ticket, Action::Land)?;
        let result = self.land(&ticket.base, commit);
        self.measured(&ticket, Default::default(), result.as_ref().map(|_| None))?;
        result?;
        let _ = self.record_simulation_mutant(commit);
        state.finish(self, ticket, Outcome::Landed)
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
        let bytes = serde_json::to_vec(&doc)?;
        if bytes.len() <= SIM_LEDGER_BYTES_MAX {
            atomic(&self.state_dir, "simulation.json", &bytes)?;
        }
        Ok(())
    }
}

impl State {
    fn validate(&self) -> Result<()> {
        if let Some(job) = &self.delivery {
            ensure!(
                self.active.as_ref().is_none_or(|a| a.ticket.id != job.id)
                    && job.id <= self.sequence,
                "conflicting operations"
            );
            job.validate()?;
        }
        let mut ids = std::collections::BTreeSet::new();
        ensure!(
            self.jobs.len() <= 16
                && self.queue.len() <= HISTORY_MAX
                && self.changes.len() <= crate::project::FILES_MAX
                && self.changes_break.len() <= crate::project::FILES_MAX
                && self.removed_checks.len() <= REMOVED_CHECKS_MAX,
            "invalid queue size"
        );
        for job in self.delivery.iter().chain(&self.queue) {
            job.validate()?;
            ensure!(
                job.id <= self.sequence && ids.insert(job.id),
                "duplicate delivery"
            );
        }
        for task in &self.jobs {
            ensure!(
                !matches!(
                    task.action,
                    Action::Publish | Action::Consult | Action::Land
                ) && ids.insert(task.ticket.id),
                "invalid worker"
            );
        }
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
                    && item.attempts <= 16
                    && item
                        .last_failure
                        .as_ref()
                        .is_none_or(|f| f.len() <= PROVEN_FAILURE_BYTES_MAX),
                "invalid proven backlog entry"
            );
        }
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
        if failures.is_empty() && !unparsed {
            self.baseline = key.clone();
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
    }

    pub fn record_proven(&mut self, mut bug: ProvenBug) {
        if let Some(pos) = self
            .proven
            .iter()
            .position(|existing| existing.fingerprint == bug.fingerprint)
        {
            let prior = self.proven.remove(pos);
            bug.attempts = prior.attempts.saturating_add(1).min(16);
        }
        self.proven.push(bug);
        while self.proven.len() > PROVEN_MAX {
            self.proven.remove(0);
        }
    }

    pub fn clear_proven(&mut self, fingerprint: &str) {
        self.proven.retain(|item| item.fingerprint != fingerprint);
    }

    pub fn push_sim_claim(&mut self, item: SimClaim) {
        self.sim_claims
            .retain(|existing| !(existing.seed == item.seed && existing.runtime == item.runtime));
        self.sim_claims.push(item);
        while self.sim_claims.len() > SIM_CLAIMS_MAX {
            self.sim_claims.remove(0);
        }
    }

    pub fn clear_sim_claim(&mut self, seed: u64) {
        self.sim_claims.retain(|item| item.seed != seed);
    }

    pub fn record_sibling_seed(&mut self, seed: SiblingSeed) {
        self.sibling_seeds.retain(|existing| {
            !(existing.source_target == seed.source_target && existing.title == seed.title)
        });
        self.sibling_seeds.push(seed);
        while self.sibling_seeds.len() > SIBLING_SEEDS_MAX {
            self.sibling_seeds.remove(0);
        }
    }

    pub fn idle(&self) -> Result<()> {
        ensure!(
            self.jobs.is_empty() && self.queue.is_empty(),
            "work pending"
        );
        if let Some(job) = &self.delivery {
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
        repo.complete(&ticket, outcome, reconciled)?;
        self.active = None;
        let record = Record { ticket, outcome };
        self.recent.retain(|r| r.ticket.id != record.ticket.id);
        self.recent.insert(0, record.clone());
        self.recent.truncate(HISTORY_MAX);
        repo.save(self)?;
        Ok(record)
    }
}
