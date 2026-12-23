mod delivery;
mod evidence;
mod rebase;
mod reopen;
mod train;
pub use evidence::Bundle;
pub(crate) use evidence::{seal, validate};

use crate::{Repo, State, Ticket, learning::bounded};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::process::Command;
use symbiote_core::{
    Outcome,
    accept::{
        Gate, Merge, Next, Phase, TRAIN_MAX, TRIES_MAX, UNSETTLED_MAX, is_refused, may_merge,
    },
};

const POLICY_BYTES_MAX: usize = 16384;
const CHECKS_MAX: usize = 64;
const NAME_BYTES_MAX: usize = 128;
const ARCHIVE_BYTES_MAX: usize = 128 * 1024 * 1024;
const VERIFY_SECS_MAX: u64 = 1800;
const _: () = {
    assert!(POLICY_BYTES_MAX < ARCHIVE_BYTES_MAX);
    assert!(CHECKS_MAX * NAME_BYTES_MAX <= POLICY_BYTES_MAX);
    assert!(crate::SOURCE_BYTES_MAX <= ARCHIVE_BYTES_MAX);
};

pub(crate) fn sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub repository: String,
    pub repository_id: u64,
    pub branch: String,
    pub app_id: u64,
    pub checks: Vec<String>,
    #[serde(default)]
    pub default_checks: Option<Vec<String>>,
    #[serde(default)]
    verifier_sha256: Option<String>,
    #[serde(default)]
    pub automatic: bool,
}

impl Policy {
    pub fn required(&self, branch: &str) -> &[String] {
        if branch == self.branch {
            self.default_checks.as_deref().unwrap_or(&self.checks)
        } else {
            &self.checks
        }
    }

    pub fn validate(&self) -> Result<()> {
        let name = |s: &str| {
            (1..=NAME_BYTES_MAX).contains(&s.len())
                && !s.starts_with('.')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        };
        ensure!(
            self.repository
                .split_once('/')
                .is_some_and(|(o, r)| name(o) && name(r))
                && name(&self.branch)
                && self.repository_id > 0
                && self.app_id > 0,
            "invalid repository binding"
        );
        for checks in [&self.checks[..], self.required(&self.branch)] {
            ensure!(
                (1..=CHECKS_MAX).contains(&checks.len())
                    && checks.iter().all(|s| !s.trim().is_empty()
                        && s.len() <= NAME_BYTES_MAX
                        && !s.chars().any(char::is_control)),
                "required checks missing or invalid"
            );
        }
        ensure!(
            self.verifier_sha256
                .as_ref()
                .is_none_or(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "invalid verifier fingerprint"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Delivery {
    pub id: u64,
    policy: Policy,
    base: String,
    branch: String,
    commit: String,
    tree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proven_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<String>,
    #[serde(default)]
    tries: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stacked: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    riders: Vec<Delivery>,
    pub phase: Phase,
}

#[derive(Default)]
pub struct Refusal {
    pub tests: Vec<String>,
    pub text: String,
}

#[derive(Clone)]
pub struct Preflight {
    pub(crate) head: String,
    pub(crate) policy: Option<Policy>,
}

#[derive(Debug)]
pub struct GateHold(pub Gate);

impl std::fmt::Display for GateHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "default branch checks have not passed ({:?})", self.0)
    }
}

impl std::error::Error for GateHold {}

#[derive(Debug)]
struct Unfit(u64);

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        assert!(self.0 > 0);
        write!(f, "the evidence of run {} no longer holds", self.0)
    }
}

impl std::error::Error for Unfit {}

impl Delivery {
    fn matches_run(&self, run: &Ticket) -> bool {
        self.id == run.id
            && self.base == run.base.head
            && run
                .proposal
                .as_ref()
                .is_some_and(|p| p.commit == self.commit && p.branch == self.branch)
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn verified_tree(&self) -> Option<&str> {
        self.verified_tree.as_deref()
    }

    pub fn members(&self) -> impl Iterator<Item = &Delivery> {
        assert!(self.riders.len() < UNSETTLED_MAX);
        assert!(self.riders.iter().all(|rider| rider.riders.is_empty()));
        self.riders.iter().chain([self])
    }

    fn tip_tree(&self) -> &str {
        assert!(self.riders.is_empty() || self.stacked.is_some());
        self.stacked.as_deref().unwrap_or(&self.tree)
    }

    fn tip_parent(&self) -> &str {
        let below = self.riders.last().map(|rider| rider.phase.sha());
        assert_ne!(below, Some(None), "a rider without its commit");
        assert_ne!(below.flatten(), self.phase.sha());
        below.flatten().unwrap_or(&self.base)
    }

    fn absorb(&mut self, mut earlier: Delivery) {
        assert!(matches!(self.phase, Phase::Monitoring(_)));
        assert!(matches!(earlier.phase, Phase::Monitoring(_)));
        let mut riders = std::mem::take(&mut earlier.riders);
        riders.push(earlier);
        riders.append(&mut self.riders);
        self.riders = riders;
        assert!(self.members().count() <= UNSETTLED_MAX);
    }

    fn is_proven(&self) -> bool {
        assert!(
            self.members()
                .all(|job| job.proven_on.as_ref() != Some(&job.base))
        );
        self.members().all(|job| job.proven_on.is_none())
    }

    pub(crate) fn prepare(repo: &Repo, run: &Ticket, policy: Policy) -> Result<Self> {
        let p = run.proposal.as_ref().context("missing proposal")?;
        ensure!(
            policy.branch == run.base.branch && sha(&p.commit),
            "unexpected proposal identity"
        );
        let job = Self {
            id: run.id,
            base: run.base.head.clone(),
            branch: p.branch.clone(),
            commit: p.commit.clone(),
            tree: repo.git(&["rev-parse", &format!("{}^{{tree}}", p.commit)])?,
            proven_on: None,
            verified_tree: None,
            refused: None,
            tries: 0,
            failed: vec![],
            stacked: None,
            riders: vec![],
            policy,
            phase: Phase::Preparing,
        };
        job.validate()?;
        assert_eq!(job.id, run.id);
        assert!(job.phase.sha().is_none());
        assert!(job.verified_tree.is_none());
        Ok(job)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let merged = matches!(self.phase, Phase::Monitoring(_));
        let limit = if merged { UNSETTLED_MAX } else { TRAIN_MAX };
        let fits = |rider: &Self| rider.riders.is_empty() && (merged || rider.base == self.base);
        ensure!(
            self.riders.len() < limit
                && self.riders.iter().all(fits)
                && self.stacked.as_deref().is_none_or(sha)
                && (merged || self.riders.is_empty() || self.stacked.is_some()),
            "invalid train"
        );
        self.members().try_for_each(Self::validate_member)
    }

    fn validate_member(&self) -> Result<()> {
        self.policy.validate()?;
        ensure!(
            self.id > 0
                && sha(&self.base)
                && sha(&self.commit)
                && sha(&self.tree)
                && self.proven_on.as_deref().is_none_or(sha)
                && self.verified_tree.as_deref().is_none_or(sha)
                && self.refused.as_deref().is_none_or(sha)
                && self.tries < TRIES_MAX
                && (self.tries > 0 || self.failed.is_empty())
                && self
                    .phase
                    .sha()
                    .is_none_or(|head| sha(head) && head != self.base)
                && self.branch == format!("symbiote/{}-{}", self.id, &self.commit[..12]),
            "invalid delivery"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub repository: String,
    pub merged: Option<String>,
    pub gate: Gate,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub trait Remote {
    fn current(&mut self, policy: &Policy) -> Result<String>;
    fn stage(&mut self, policy: &Policy, bundle: &Bundle) -> Result<String>;
    fn publish(&mut self, policy: &Policy, branch: &str, head: &str) -> Result<()>;
    fn branch(&mut self, policy: &Policy, branch: &str) -> Result<Option<String>>;
    fn checks(&mut self, policy: &Policy, branch: &str, head: &str) -> Result<Gate>;
    fn verify(&mut self, policy: &Policy, head: &str, tree: &str, base: &str) -> Result<()>;
    fn contains(&mut self, policy: &Policy, head: &str, tip: &str) -> Result<bool>;
    fn merge(&mut self, policy: &Policy, head: &str) -> Result<Merge>;
    fn rerun(&mut self, _policy: &Policy, _branch: &str, _head: &str) -> Result<bool> {
        Ok(false)
    }
    fn failure(&mut self, _: &Policy, _branch: &str, _head: &str) -> Result<Refusal> {
        Ok(Refusal::default())
    }
    fn delete_branch(&mut self, _policy: &Policy, _branch: &str) -> Result<()> {
        Ok(())
    }
}

impl Repo {
    pub fn automatic(&self) -> Result<bool> {
        let file = self.state_dir.join("github.json");
        if !file.try_exists()? && !file.is_symlink() {
            return Ok(false);
        }
        Ok(self.binding()?.automatic)
    }

    fn verify_project(&self, policy: &Policy, tree: &str) -> Result<Option<String>> {
        let Some(expected) = &policy.verifier_sha256 else {
            return Ok(None);
        };
        let path = self.state_dir.join("verify");
        ensure!(
            path.is_file() && !path.is_symlink() && sha(tree),
            "missing local verifier or invalid tree"
        );
        let script = bounded(&path, POLICY_BYTES_MAX)?;
        ensure!(
            &format!("{:x}", Sha256::digest(&script)) == expected,
            "local verifier changed"
        );
        let archive = self.bytes(
            &["archive", "--format=tar", tree],
            vec![],
            ARCHIVE_BYTES_MAX,
        )?;
        assert!(archive.len() <= ARCHIVE_BYTES_MAX);
        assert!(script.len() <= POLICY_BYTES_MAX);
        let reply = crate::process::run(
            Command::new("/bin/bash")
                .env_clear()
                .env("HOME", std::env::var_os("HOME").context("missing home")?)
                .env("PATH", "/usr/bin:/bin")
                .current_dir(&self.state_dir)
                .args(["-c", &String::from_utf8(script)?, "verify", tree]),
            archive,
            POLICY_BYTES_MAX,
            VERIFY_SECS_MAX,
        )
        .context("project verification failed")?;
        let reply = String::from_utf8_lossy(&reply);
        if reply == "verified\n" {
            return Ok(None);
        }
        let reason = reply.strip_prefix("rejected\n").map(str::trim);
        let reason = reason.context("incomplete project verification")?;
        ensure!(!reason.is_empty(), "project verification gave no reason");
        Ok(Some(reason.to_owned()))
    }

    pub fn validate_project(&self) -> Result<Value> {
        let _lock = self.lock()?;
        self.state()?.idle()?;
        let policy = self.binding()?;
        let base = self.base()?;
        ensure!(
            self.clean()? && base.branch == policy.branch && policy.verifier_sha256.is_some(),
            "expected configured verifier and clean default branch"
        );
        let tree = self.git(&["rev-parse", &format!("{}^{{tree}}", base.head)])?;
        if let Some(reason) = self.verify_project(&policy, &tree)? {
            bail!("project verification failed: {reason}");
        }
        ensure!(base == self.base()?, "base moved");
        Ok(json!({"base":base,"tree":tree,"verified":true,"published":false}))
    }

    fn binding(&self) -> Result<Policy> {
        let file = self.state_dir.join("github.json");
        ensure!(
            file.is_file() && !file.is_symlink(),
            "missing local GitHub policy in .git/symbiote/github.json"
        );
        let p: Policy = serde_json::from_slice(&bounded(&file, POLICY_BYTES_MAX)?)?;
        p.validate()?;
        Ok(p)
    }

    pub fn work_base(&self) -> Result<Preflight> {
        let _lock = self.lock()?;
        let state = self.state()?;
        ensure!(
            state.active.is_none() && state.jobs.is_empty(),
            "outstanding work"
        );
        let policy = match self.automatic()? {
            true => Some(self.binding()?),
            false => None,
        };
        assert!(policy.as_ref().is_none_or(|p| p.automatic));
        ensure!(policy.is_none() || self.clean()?, "clean checkout required");
        if state.delivery.is_none() {
            self.refresh()?;
        }
        let base = self.base()?;
        let fits = policy.as_ref().is_none_or(|p| p.branch == base.branch);
        ensure!(fits, "wrong branch");
        Ok(Preflight {
            policy,
            head: base.head,
        })
    }
    pub fn github_policy(&self) -> Result<Policy> {
        self.binding()
    }
    pub fn github_ready<R: Remote>(&self, open: impl FnOnce() -> Result<R>) -> Result<Preflight> {
        let _lock = self.lock()?;
        self.state()?.idle()?;
        let local = self.discover(None)?;
        ensure!(
            !local.guidance.proposals_only,
            "policy requires proposals only"
        );
        let policy = self.binding()?;
        ensure!(
            local.base.branch == policy.branch && self.clean()?,
            "expected a clean configured branch"
        );
        self.refresh()?;
        let mut remote = open()?;
        let head = remote.current(&policy)?;
        ensure!(
            head == self.base()?.head,
            "sync the checkout with the protected branch first"
        );
        let gate = remote.checks(&policy, &policy.branch, &head)?;
        if gate != Gate::Passed {
            return Err(GateHold(gate).into());
        }
        Ok(Preflight {
            head,
            policy: Some(policy),
        })
    }

    pub fn withdraw(&self, id: u64) -> Result<Value> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let job = state.delivery.clone().context("nothing pending")?;
        ensure!(
            job.id == id && !matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_)),
            "different run or merge already attempted"
        );
        let trace = self.trace(id)?.context("missing trace")?;
        ensure!(
            trace.delivery.is_none(),
            "delivery complete, resume with review --apply"
        );
        self.end_job(&mut state, &job, Outcome::Declined, Gate::Missing)
    }

    pub fn review(&self, id: u64) -> Result<Value> {
        let _lock = self.lock()?;
        let state = self.state()?;
        if let Some(job) = state.open_fixes().find(|j| j.id == id) {
            return Ok(json!({"pending":job}));
        }
        let trace = self.trace(id)?.context("unknown run")?;
        if trace.outcome != Some(Outcome::Ready) {
            return Ok(json!({"id":id,"outcome":trace.outcome,"delivery":trace.delivery}));
        }
        let bundle = self.bundle(id)?;
        assert_eq!(bundle.ticket.id, id);
        assert!(bundle.ticket.proposal.is_some());
        Ok(json!({
            "id":id,"base":bundle.ticket.base,"proposal":bundle.ticket.proposal,
            "independent_review":true,"files":trace.changed,
            "proposals_only":!bundle.allowed,"github_configured":self.binding().is_ok(),
            "published":false
        }))
    }

    fn unlocked<T>(
        &self,
        lock: &File,
        state: &mut State,
        job: &Delivery,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let base = self.base()?;
        assert!(state.active.is_none());
        assert_eq!(state.delivery.as_ref(), Some(job));
        lock.unlock()?;
        let result = work();
        lock.lock()?;
        *state = self.state()?;
        let value = result?;
        ensure!(
            state.active.is_none()
                && state.delivery.as_ref() == Some(job)
                && self.binding()? == job.policy
                && self.base()? == base
                && self.clean()?,
            "delivery changed during checks"
        );
        assert!(state.sequence >= job.id);
        Ok(value)
    }

    fn save_job(&self, state: &mut State, job: &Delivery) -> Result<()> {
        assert!(state.delivery.as_ref().is_none_or(|old| old.id == job.id));
        assert!(
            state
                .queue
                .iter()
                .all(|queued| job.members().all(|j| j.id != queued.id))
        );
        assert!(state.active.is_none());
        state.delivery = Some(job.clone());
        if matches!(job.phase, Phase::Monitoring(_)) {
            let mut landing = job.clone();
            if let Some(earlier) = state.landing.take() {
                landing.absorb(earlier);
            }
            state.landing = Some(landing);
            state.advance(job.id);
        }
        assert!(state.deliveries().any(|open| open.id == job.id));
        self.save(state)
    }

    fn end_job(
        &self,
        state: &mut State,
        job: &Delivery,
        outcome: Outcome,
        gate: Gate,
    ) -> Result<Value> {
        assert!(state.deliveries().any(|open| open.id == job.id));
        assert!(matches!(
            outcome,
            Outcome::Landed | Outcome::Stale | Outcome::Declined | Outcome::Rejected
        ));
        if outcome == Outcome::Landed {
            assert!(matches!(job.phase, Phase::Monitoring(_)));
            assert!(matches!(gate, Gate::Passed | Gate::Failed));
            for rider in &job.riders {
                assert_ne!(rider.phase.sha(), job.phase.sha());
                state.alight(rider.id);
                self.settle(state, rider, outcome, gate)?;
            }
        }
        state.receipt(job.id, outcome, gate);
        let receipt = self.settle(state, job, outcome, gate)?;
        Ok(json!({"id":job.id,"outcome":outcome,"delivery":receipt}))
    }

    fn settle(
        &self,
        state: &mut State,
        job: &Delivery,
        outcome: Outcome,
        gate: Gate,
    ) -> Result<Receipt> {
        assert!(state.open_fixes().all(|open| open.id != job.id));
        let run = self.trace(job.id)?.context("missing trace")?.run;
        let receipt = Receipt {
            repository: job.policy.repository.clone(),
            outcome,
            merged: if outcome == Outcome::Landed {
                job.phase.sha().map(str::to_owned)
            } else {
                None
            },
            gate,
            note: None,
        };
        assert_eq!(receipt.merged.is_some(), outcome == Outcome::Landed);
        self.update_trace(&run, |t| {
            t.delivery = Some(receipt.clone());
            Ok(())
        })?;
        self.reopen(state, &run, outcome)?;
        if outcome == Outcome::Landed
            && gate == Gate::Passed
            && let Some(merged) = &receipt.merged
        {
            let _ = self.record_simulation_mutant(merged);
        }
        state.finish(self, run, outcome)?;
        assert!(state.open_fixes().all(|open| open.id != job.id));
        assert!(state.recent.first().is_some_and(|r| r.ticket.id == job.id));
        Ok(receipt)
    }
}

impl State {
    fn is_held(&self) -> bool {
        let count = |job: &Option<Delivery>| job.as_ref().map_or(0, |job| job.members().count());
        let (unsettled, aboard) = (count(&self.landing), count(&self.delivery));
        assert!(self.delivery.is_some() || self.queue.is_empty());
        assert!(self.suspended.is_none_or(|id| id <= self.sequence));
        self.suspended.is_some() || aboard > 0 && !may_merge(unsettled, aboard)
    }

    fn main_gate(&self, policy: &Policy, head: &str, remote: &mut impl Remote) -> Result<Gate> {
        assert!(sha(head));
        assert!(!policy.branch.starts_with("symbiote/"));
        let gate = remote.checks(policy, &policy.branch, head)?;
        if gate != Gate::Failed || self.landing.is_some() {
            return Ok(gate);
        }
        let is_again = remote.rerun(policy, &policy.branch, head)?;
        Ok(if is_again { Gate::Running } else { gate })
    }

    fn trusts(&self, job: &Delivery, remote: &mut impl Remote) -> Result<bool> {
        let landing = self.landing.as_ref().map(|last| &last.phase);
        assert!(landing.is_none_or(|phase| matches!(phase, Phase::Monitoring(_))));
        let is_ours = landing.and_then(Phase::sha) == Some(&job.base);
        let gate = self.main_gate(&job.policy, &job.base, remote)?;
        Ok(gate == Gate::Passed || gate != Gate::Failed && is_ours)
    }

    fn receipt(&mut self, id: u64, outcome: Outcome, gate: Gate) {
        if outcome == Outcome::Landed && gate == Gate::Failed {
            self.suspended = Some(id);
        }
        if self.landing.take_if(|job| job.id == id).is_none() {
            if let Some(mut lead) = self.delivery.clone() {
                self.unload(&mut lead, 0);
            }
            self.advance(id);
        }
        assert!(self.deliveries().all(|job| job.id != id));
    }

    fn alight(&mut self, id: u64) {
        assert!(self.open_fixes().any(|job| job.id == id));
        for lead in self.landing.iter_mut().chain(&mut self.delivery) {
            lead.riders.retain(|rider| rider.id != id);
        }
        assert!(self.open_fixes().all(|job| job.id != id));
    }

    fn advance(&mut self, id: u64) {
        assert_eq!(self.delivery.as_ref().map(|j| j.id), Some(id));
        let next = self.queue.first().map(|j| j.id);
        let waiting = self.queue.len();
        self.delivery = if self.queue.is_empty() {
            None
        } else {
            Some(self.queue.remove(0))
        };
        assert_eq!(self.delivery.as_ref().map(|j| j.id), next);
        assert_eq!(
            self.queue.len() + usize::from(self.delivery.is_some()),
            waiting
        );
        assert!(self.queue.iter().all(|job| job.id != id));
    }
}
