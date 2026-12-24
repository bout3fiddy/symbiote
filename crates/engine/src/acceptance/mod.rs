mod delivery;
mod evidence;
mod lanes;
mod rebase;
mod reopen;
pub use evidence::Bundle;
pub(crate) use evidence::{seal, validate};

use crate::{Record, Repo, State, Ticket, database::Saving, journal, learning::bounded};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::process::Command;
use symbiote_core::{
    Outcome,
    accept::{Gate, Merge, Next, Phase, TRIES_MAX, UNSETTLED_MAX, is_refused, may_rerun_main},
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
    #[serde(default)]
    rechecked_after: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<String>,
    #[serde(default)]
    tries: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    own: Option<Gate>,
    pub phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    policy: Option<Policy>,
    base: String,
    branch: String,
    commit: String,
    tree: String,
    proven_on: Option<String>,
    rechecked_after: u64,
    verified_tree: Option<String>,
    refused: Option<String>,
    tries: u32,
    failed: Vec<String>,
    own: Option<Gate>,
    phase: Phase,
}

#[derive(Default)]
pub struct Refusal {
    pub tests: Vec<String>,
    pub text: String,
}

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

    pub(crate) fn is_merged(&self) -> bool {
        matches!(self.phase, Phase::Monitoring(_))
    }

    fn receipt(&self, outcome: Outcome, gate: Gate) -> Receipt {
        assert!(outcome != Outcome::Landed || self.is_merged());
        assert_eq!(outcome == Outcome::Landed, self.own.is_some());
        let merged = self.phase.sha().filter(|_| outcome == Outcome::Landed);
        Receipt {
            repository: self.policy.repository.clone(),
            merged: merged.map(str::to_owned),
            gate,
            own: self.own,
            outcome,
            note: None,
        }
    }

    fn unpublish(&mut self) {
        assert!(!matches!(
            self.phase,
            Phase::Merging(_) | Phase::Monitoring(_)
        ));
        if let Phase::Checking(head) | Phase::Publishing(head) = &self.phase {
            self.refused = Some(head.clone());
        }
        assert_ne!(self.refused.as_ref(), Some(&self.base));
        self.phase = Phase::Preparing;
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
            rechecked_after: 0,
            verified_tree: None,
            refused: None,
            tries: 0,
            failed: vec![],
            own: None,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<Gate>,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Receipt {
    pub(crate) fn broke_main(&self) -> bool {
        assert_eq!(self.merged.is_some(), self.outcome == Outcome::Landed);
        assert!(self.own.is_none() || self.merged.is_some());
        let is_red = self.gate == Gate::Failed && self.own != Some(Gate::Passed);
        self.merged.is_some() && is_red
    }
}

pub trait SignIn: Send + 'static {
    type Remote: Remote + Clone + Send + 'static;
    fn open(&mut self) -> Result<Self::Remote>;
    fn revision(&self) -> Result<u64>;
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
        Ok(self.delivery_policy()?.is_some())
    }

    pub(crate) fn delivery_policy(&self) -> Result<Option<Policy>> {
        let file = self.state_dir.join("github.json");
        if !file.try_exists()? && !file.is_symlink() {
            return Ok(None);
        }
        Ok(Some(self.binding()?).filter(|policy| policy.automatic))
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

    pub fn start_work(&self) -> Result<()> {
        let _lock = self.transaction(true)?;
        let state = self.state()?;
        ensure!(state.jobs.is_empty(), "outstanding work");
        let policy = self.delivery_policy()?;
        ensure!(policy.is_none() || self.clean()?, "clean checkout required");
        if state.delivery.is_none() {
            self.refresh()?;
        }
        let base = self.base()?;
        let fits = policy.as_ref().is_none_or(|p| p.branch == base.branch);
        ensure!(fits, "wrong branch");
        Ok(())
    }
    pub fn github_policy(&self) -> Result<Policy> {
        self.binding()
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
        assert!(!state.waiting.contains(id));
        let closed = self.end_job(&mut state, &job, Outcome::Declined, Gate::Missing, None)?;
        assert!(state.open_fixes().all(|open| open.id != id));
        Ok(closed)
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
        assert_eq!(state.delivery.as_ref(), Some(job));
        lock.unlock()?;
        let result = work();
        lock.lock()?;
        *state = self.state()?;
        let value = result?;
        ensure!(
            state.delivery.as_ref() == Some(job)
                && self.binding()? == job.policy
                && self.base()? == base
                && self.clean()?,
            "delivery changed during checks"
        );
        assert!(state.sequence >= job.id);
        Ok(value)
    }

    fn save_job(&self, state: &mut State, job: &Delivery) -> Result<()> {
        state.track(job);
        self.save(state)
    }

    fn end_job(
        &self,
        state: &mut State,
        job: &Delivery,
        outcome: Outcome,
        gate: Gate,
        told: Option<&str>,
    ) -> Result<Value> {
        assert!(state.deliveries().any(|open| open.id == job.id));
        assert!(matches!(
            outcome,
            Outcome::Landed | Outcome::Stale | Outcome::Declined | Outcome::Rejected
        ));
        let ended = state.receipt(job, outcome, gate);
        for fix in &ended {
            self.note_merge(&fix.receipt(outcome, gate));
        }
        self.change(|db| {
            for fix in &ended {
                state.close(db, fix.id, &fix.receipt(outcome, gate))?;
            }
            told.map_or(Ok(()), |told| journal::explain(db, job.id, told))
        })?;
        Ok(json!({"id":job.id,"outcome":outcome,"delivery":job.receipt(outcome, gate)}))
    }

    pub(crate) fn note_merge(&self, receipt: &Receipt) {
        assert_eq!(receipt.merged.is_some(), receipt.outcome == Outcome::Landed);
        let merged = receipt.merged.as_ref().filter(|_| !receipt.broke_main());
        let learnt = merged.map(|commit| self.record_simulation_mutant(commit));
        assert!(learnt.is_none() || receipt.merged.is_some());
    }
}

impl State {
    pub(crate) fn close(&mut self, db: &Saving<'_>, id: u64, receipt: &Receipt) -> Result<Record> {
        assert!(self.open_fixes().all(|open| open.id != id));
        assert_eq!(receipt.merged.is_some(), receipt.outcome == Outcome::Landed);
        let run = journal::trace(db, id)?.context("missing trace")?.run;
        journal::update(db, id, |trace| {
            trace.delivery = Some(receipt.clone());
            Ok(())
        })?;
        let record = self.finish(db, run, receipt.outcome)?;
        assert!(!self.waiting.contains(id));
        assert_eq!(record.ticket.id, id);
        Ok(record)
    }

    fn main_gate(&self, policy: &Policy, head: &str, remote: &mut impl Remote) -> Result<Gate> {
        assert!(sha(head));
        assert!(!policy.branch.starts_with("symbiote/"));
        let gate = remote.checks(policy, &policy.branch, head)?;
        let may_rerun = may_rerun_main(gate, self.landing.len(), false);
        let is_again = may_rerun && remote.rerun(policy, &policy.branch, head)?;
        assert!(!is_again || self.landing.is_empty());
        Ok(if is_again { Gate::Running } else { gate })
    }

    fn trusts(&self, job: &Delivery, remote: &mut impl Remote) -> Result<bool> {
        let landing = self.landing.first();
        assert!(landing.is_none_or(Delivery::is_merged));
        let is_ours = landing.and_then(|last| last.phase.sha()) == Some(&job.base);
        let gate = self.main_gate(&job.policy, &job.base, remote)?;
        Ok(gate == Gate::Passed || gate != Gate::Failed && is_ours)
    }
}
