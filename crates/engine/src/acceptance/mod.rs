mod evidence;
pub use evidence::Bundle;
pub(crate) use evidence::seal;

use crate::{Repo, State, Ticket, learning::bounded};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;
use symbiote_core::{
    Outcome,
    accept::{Gate, Merge, Next, Phase},
};

const POLICY_BYTES_MAX: usize = 16384;
const CHECKS_MAX: usize = 64;
const NAME_BYTES_MAX: usize = 128;
const ARCHIVE_BYTES_MAX: usize = 128 * 1024 * 1024;
const VERIFY_SECS_MAX: u64 = 1800;

fn sha(value: &str) -> bool {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub id: u64,
    policy: Policy,
    base: String,
    branch: String,
    commit: String,
    tree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verified_tree: Option<String>,
    pub phase: Phase,
}

#[derive(Clone)]
pub struct Preflight {
    pub(crate) head: String,
    pub(crate) policy: Policy,
}

#[derive(Debug)]
pub struct GateHold(pub Gate);

impl std::fmt::Display for GateHold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "default branch checks have not passed ({:?})", self.0)
    }
}

impl std::error::Error for GateHold {}

impl Delivery {
    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn verified_tree(&self) -> Option<&str> {
        self.verified_tree.as_deref()
    }

    pub(crate) fn prepare(repo: &Repo, run: &Ticket, policy: Policy) -> Result<Self> {
        let p = run.proposal.as_ref().context("missing proposal")?;
        ensure!(
            policy.branch == run.base.branch && sha(&p.commit),
            "unexpected proposal identity"
        );
        Ok(Self {
            id: run.id,
            base: run.base.head.clone(),
            branch: p.branch.clone(),
            commit: p.commit.clone(),
            tree: repo.git(&["rev-parse", &format!("{}^{{tree}}", p.commit)])?,
            verified_tree: None,
            policy,
            phase: Phase::Preparing,
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        self.policy.validate()?;
        ensure!(
            self.id > 0
                && sha(&self.base)
                && sha(&self.commit)
                && sha(&self.tree)
                && self.verified_tree.as_deref().is_none_or(sha)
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

    fn verify_project(&self, policy: &Policy, tree: &str) -> Result<()> {
        let Some(expected) = &policy.verifier_sha256 else {
            return Ok(());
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
        ensure!(reply == b"verified\n", "incomplete project verification");
        Ok(())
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
        self.verify_project(&policy, &tree)?;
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
        let policy = self.binding()?;
        ensure!(
            policy.automatic && self.clean()?,
            "automatic policy or clean checkout required"
        );
        if state.delivery.is_none() {
            self.refresh()?;
        }
        let base = self.base()?;
        ensure!(base.branch == policy.branch, "wrong branch");
        Ok(Preflight {
            policy,
            head: base.head,
        })
    }
    pub fn github_policy(&self) -> Result<Policy> {
        self.binding()
    }
    pub fn cached(&self, ready: &Preflight) -> Result<bool> {
        Ok(self
            .state()?
            .baseline
            .split_once(':')
            .is_some_and(|(head, _)| head == ready.head))
    }
    pub fn github_ready<R: Remote>(&self, open: impl FnOnce() -> Result<R>) -> Result<Preflight> {
        let _lock = self.lock()?;
        self.state()?.idle()?;
        let local = self.discover(None)?;
        ensure!(
            !local.is_harness && !local.guidance.proposals_only,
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
        Ok(Preflight { head, policy })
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
        self.end_job(
            &mut state,
            &job,
            trace.run,
            Outcome::Declined,
            Gate::Missing,
        )
    }

    pub fn review(&self, id: u64) -> Result<Value> {
        let _lock = self.lock()?;
        let state = self.state()?;
        if let Some(job) = state.delivery.filter(|j| j.id == id) {
            return Ok(json!({"pending":job}));
        }
        let trace = self.trace(id)?.context("unknown run")?;
        if trace.outcome != Some(Outcome::Ready) {
            return Ok(json!({"id":id,"outcome":trace.outcome,"delivery":trace.delivery}));
        }
        let bundle = self.bundle(id)?;
        Ok(
            json!({"id":id,"base":bundle.ticket.base,"proposal":bundle.ticket.proposal,"independent_review":true,"files":trace.changed,
            "proposals_only":!bundle.allowed,"github_configured":self.binding().is_ok(),"published":false}),
        )
    }

    fn save_job(&self, state: &mut State, job: &Delivery) -> Result<()> {
        state.delivery = Some(job.clone());
        self.save(state)
    }

    fn end_job(
        &self,
        state: &mut State,
        job: &Delivery,
        run: Ticket,
        outcome: Outcome,
        gate: Gate,
    ) -> Result<Value> {
        let receipt = Receipt {
            repository: job.policy.repository.clone(),
            outcome,
            merged: if outcome == Outcome::Landed {
                job.phase.sha().map(str::to_owned)
            } else {
                None
            },
            gate,
        };
        self.update_trace(&run, |t| {
            t.delivery = Some(receipt.clone());
            Ok(())
        })?;
        state.receipt(job.id, outcome, gate);
        if outcome == Outcome::Landed
            && gate == Gate::Passed
            && let Some(merged) = &receipt.merged
        {
            let _ = self.record_simulation_mutant(merged);
        }
        state.finish(self, run, outcome)?;
        Ok(json!({"id":job.id,"outcome":outcome,"delivery":receipt}))
    }

    pub fn accept<R: Remote>(&self, id: u64, open: impl FnOnce() -> Result<R>) -> Result<Value> {
        self.accept_with(id, open, None)
    }

    pub fn accept_with<R: Remote>(
        &self,
        id: u64,
        open: impl FnOnce() -> Result<R>,
        workers: Option<&mut dyn crate::Workers>,
    ) -> Result<Value> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        let trace = self.trace(id)?.context("unknown run")?;
        ensure!(
            state.active.is_none() && id <= state.sequence,
            "run is not complete"
        );
        let run = trace.run;
        if let Some(receipt) = trace.delivery {
            if let Some(job) = state.delivery.as_ref().filter(|j| j.id == id) {
                ensure!(
                    job.policy.repository == receipt.repository
                        && receipt.merged.as_deref()
                            == job
                                .phase
                                .sha()
                                .filter(|_| receipt.outcome == Outcome::Landed),
                    "mismatched delivery receipt"
                );
                state.receipt(job.id, receipt.outcome, receipt.gate);
                state.finish(self, run, receipt.outcome)?;
            }
            return Ok(json!({"id":id,"delivery":receipt,"outcome":receipt.outcome}));
        }
        let mut job = if let Some(job) = state.delivery.clone() {
            ensure!(job.id == id, "another proposal is pending");
            ensure!(
                job.base == run.base.head
                    && run
                        .proposal
                        .as_ref()
                        .is_some_and(|p| p.commit == job.commit),
                "pending identity mismatch"
            );
            job
        } else {
            Delivery::prepare(self, &run, self.binding()?)?
        };
        ensure!(
            state.suspended.is_none(),
            "delivery paused after failed main checks"
        );
        let policy = job.policy.clone();
        let write_allowed = |job: &Delivery| -> Result<Bundle> {
            let bundle = self.bundle(id)?;
            ensure!(
                bundle.allowed
                    && self.binding()? == policy
                    && bundle.tree == job.tree
                    && self.clean()?,
                "policy, tree or checkout changed"
            );
            Ok(bundle)
        };
        if state.delivery.is_none() {
            write_allowed(&job)?;
            self.save_job(&mut state, &job)?;
        }
        let mut remote = open()?;
        let current = remote.current(&policy)?;
        ensure!(sha(&current), "invalid default branch head");
        if !matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_)) && current == job.base {
            write_allowed(&job)?;
        }
        let ancestor = match &job.phase {
            Phase::Merging(head) if current != job.base && current != *head => {
                remote.contains(&policy, head, &current)?
            }
            _ => false,
        };
        let branch = if matches!(job.phase, Phase::Publishing(_) | Phase::Checking(_)) {
            remote.branch(&policy, &job.branch)?
        } else {
            None
        };
        let gate = match &job.phase {
            Phase::Preparing if current == job.base => {
                remote.checks(&policy, &policy.branch, &job.base)?
            }
            Phase::Checking(head) if current == job.base && branch.as_ref() == Some(head) => {
                remote.checks(&policy, &job.branch, head)?
            }
            Phase::Monitoring(head) => remote.checks(&policy, &policy.branch, head)?,
            _ => Gate::Missing,
        };
        let pending = |job: &Delivery| json!({"pending":job,"gate":gate});
        match job
            .phase
            .decide(&job.base, &current, branch.as_deref(), gate, ancestor)
        {
            Next::Publish => {
                if job.verified_tree.as_deref() != Some(job.tree.as_str()) {
                    self.verify_project(&policy, &job.tree)?;
                    job.verified_tree = Some(job.tree.clone());
                    self.save_job(&mut state, &job)?;
                }
                assert!(job.verified_tree.as_deref() == Some(job.tree.as_str()));
                let bundle = write_allowed(&job)?;
                ensure!(
                    remote.current(&policy)? == job.base
                        && remote.branch(&policy, &job.branch)?.is_none(),
                    "base moved or remote branch already exists"
                );
                let head = remote.stage(&policy, &bundle)?;
                ensure!(sha(&head) && head != job.base, "invalid staged revision");
                job.phase = Phase::Publishing(head.clone());
                self.save_job(&mut state, &job)?;
                remote.publish(&policy, &job.branch, &head)?;
                job.phase = Phase::Checking(head);
            }
            Next::Check => job.phase = Phase::Checking(branch.context("missing branch")?),
            Next::Merge => {
                let head = branch.context("missing candidate")?;
                remote.verify(&policy, &head, &job.tree, &job.base)?;
                ensure!(
                    remote.checks(&policy, &policy.branch, &job.base)? == Gate::Passed,
                    "default branch checks changed"
                );
                write_allowed(&job)?;
                ensure!(
                    remote.current(&policy)? == job.base
                        && remote.branch(&policy, &job.branch)?.as_ref() == Some(&head),
                    "remote moved"
                );
                job.phase = Phase::Merging(head.clone());
                self.save_job(&mut state, &job)?;
                if remote.merge(&policy, &head)? == Merge::Refused {
                    job.phase = Phase::Checking(head);
                    self.save_job(&mut state, &job)?;
                    bail!(
                        "GitHub refused the merge, review permissions and required checks or withdraw"
                    );
                }
                let _ = remote.delete_branch(&policy, &job.branch);
                job.phase = Phase::Monitoring(head);
            }
            Next::Monitor => {
                job.phase =
                    Phase::Monitoring(job.phase.sha().context("missing merged revision")?.into())
            }
            Next::Learn => {
                let _ = remote.delete_branch(&policy, &job.branch);
                return self.end_job(&mut state, &job, run, Outcome::Landed, gate);
            }
            Next::Reject => return self.end_job(&mut state, &job, run, Outcome::Rejected, gate),
            Next::Rebase => {
                let Some(workers) = workers else {
                    return self.end_job(&mut state, &job, run, Outcome::Stale, gate);
                };
                ensure!(
                    self.binding()? == policy && self.clean()?,
                    "policy or checkout changed"
                );
                match self.rebase_delivery(&mut state, &mut job, &current, &policy, workers)? {
                    RebaseOutcome::Rebased => {
                        write_allowed(&job)?;
                    }
                    RebaseOutcome::Rejected => {
                        return self.end_job(&mut state, &job, run, Outcome::Rejected, gate);
                    }
                    RebaseOutcome::Stale => {
                        return self.end_job(&mut state, &job, run, Outcome::Stale, gate);
                    }
                }
            }
            Next::Stale => return self.end_job(&mut state, &job, run, Outcome::Stale, gate),
            Next::Uncertain => bail!("uncertain GitHub write, inspect the remote before resuming"),
            Next::Wait => return Ok(pending(&job)),
        }
        self.save_job(&mut state, &job)?;
        Ok(pending(&job))
    }

    fn rebase_delivery(
        &self,
        state: &mut State,
        job: &mut Delivery,
        current: &str,
        policy: &Policy,
        workers: &mut dyn crate::Workers,
    ) -> Result<RebaseOutcome> {
        if self.base()?.head != current {
            if self.upstream.is_some() && self.clean()? {
                self.refresh()?;
            }
            if self.base()?.head != current {
                return Ok(RebaseOutcome::Stale);
            }
        }
        let trace = self.trace(job.id)?.context("missing trace")?;
        let runtime = trace.runtime.context("missing runtime")?;
        let info = self.inspect(job.id, true)?;
        let mut candidate: symbiote_core::Candidate =
            serde_json::from_value(info["evidence"]["candidate"].clone())
                .context("missing candidate")?;
        let full_inv = self.discover(Some(runtime))?;
        let Ok(mut plan) = self.plan_for_target(full_inv, runtime, &trace.run.target, None, None)
        else {
            return Ok(RebaseOutcome::Stale);
        };
        if candidate.proof.claim.existing.is_some() {
            plan.retain_regression = false;
        }
        if !candidate.edit.files.is_empty()
            || !candidate.edit.companions.is_empty()
            || !candidate.edit.additional.is_empty()
        {
            let Ok(old_context) = self.catalog_at(trace.run.base.clone(), runtime) else {
                return Ok(RebaseOutcome::Stale);
            };
            if !remap_edit(&mut candidate.edit, &old_context, &trace.companions, &plan) {
                return Ok(RebaseOutcome::Stale);
            }
        }
        let snapshot = self.snapshot(&plan)?;
        let Some(changes) = snapshot.changes(&plan, &candidate) else {
            return Ok(RebaseOutcome::Stale);
        };
        let rebased_paths: Vec<String> = changes.iter().map(|p| p.path.clone()).collect();
        let diff_out = self.git(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &job.base,
            current,
        ])?;
        let moved: std::collections::BTreeSet<&str> = diff_out.split_terminator('\0').collect();
        let overlaps = rebased_paths.iter().any(|p| moved.contains(p.as_str()))
            || trace.companions.iter().any(|p| moved.contains(p.as_str()))
            || moved.contains(trace.run.target.as_str());
        let mut prove_meter = crate::Meter::default();
        let prove_reply = workers.execute(
            &symbiote_core::Step::Prove(candidate.proof.claim.clone()),
            &plan,
            &snapshot,
            &mut prove_meter,
        )?;
        let symbiote_core::Reply::Prove(probes) = prove_reply else {
            return Ok(RebaseOutcome::Stale);
        };
        let failure = match &probes[0] {
            symbiote_core::Observation::Assertion(f)
                if !f.is_empty() && probes.iter().all(|p| p == &probes[0]) =>
            {
                f.clone()
            }
            _ => return Ok(RebaseOutcome::Stale),
        };
        candidate.proof.failure = failure;
        let baseline_before = state
            .baseline_entry(&plan.key())
            .filter(|entry| !entry.unparsed)
            .map(|entry| entry.failures.clone());
        let mut verify_meter = crate::Meter {
            baseline_before,
            fast_rebase: !overlaps && !policy.checks.is_empty(),
            ..Default::default()
        };
        let verify_reply = workers.execute(
            &symbiote_core::Step::Verify(candidate.clone()),
            &plan,
            &snapshot,
            &mut verify_meter,
        )?;
        if let Some((failures, unparsed)) = verify_meter.baseline_observed.take() {
            state.record_baseline(plan.key(), failures, unparsed);
        }
        let symbiote_core::Reply::Verify {
            checks,
            probes: verify_probes,
        } = verify_reply
        else {
            return Ok(RebaseOutcome::Stale);
        };
        if !checks
            || verify_probes
                .iter()
                .any(|p| *p != symbiote_core::Observation::Pass)
        {
            ensure!(
                !verify_meter.checks.iter().any(|c| c.code == 124),
                "rebase verification timed out"
            );
            return Ok(RebaseOutcome::Stale);
        }
        let mut review_update: Option<crate::Meter> = None;
        if overlaps {
            let finder = trace
                .stages
                .iter()
                .rev()
                .find(|s| s.action == symbiote_core::Action::Hunt)
                .and_then(|s| s.meter.model.clone());
            let author = trace
                .stages
                .iter()
                .rev()
                .find(|s| s.action == symbiote_core::Action::Repair)
                .and_then(|s| s.meter.model.clone());
            let mut review_meter = crate::Meter {
                exclude_models: finder.into_iter().chain(author).collect(),
                ..Default::default()
            };
            let review_reply = workers.execute(
                &symbiote_core::Step::Review(candidate.clone()),
                &plan,
                &snapshot,
                &mut review_meter,
            )?;
            if !matches!(review_reply, symbiote_core::Reply::Review(true)) {
                return Ok(RebaseOutcome::Rejected);
            }
            review_update = Some(review_meter);
        }
        let (new_branch, new_commit) = self.publish(&plan.base, changes, job.id)?;
        let new_tree = self.git(&["rev-parse", &format!("{new_commit}^{{tree}}")])?;
        self.verify_project(policy, &new_tree)?;
        let mut new_ticket = trace.run.clone();
        new_ticket.base = plan.base.clone();
        new_ticket.proposal = Some(crate::Proposal {
            title: candidate.proof.claim.title.clone(),
            branch: new_branch.clone(),
            commit: new_commit.clone(),
        });
        crate::atomic(
            &self.state_dir,
            &format!("proof-{}.json", job.id),
            &serde_json::to_vec_pretty(&json!({"run": new_ticket, "candidate": candidate}))?,
        )?;
        self.update_trace(&new_ticket, |t| {
            let end = t
                .stages
                .iter()
                .position(|s| s.action == symbiote_core::Action::Publish)
                .context("missing publication")?;
            t.stages.truncate(end + 1);
            let proof_idx = t
                .stages
                .iter()
                .rposition(|s| s.action == symbiote_core::Action::Prove)
                .context("missing prove stage")?;
            let repair_idx = t
                .stages
                .iter()
                .rposition(|s| s.action == symbiote_core::Action::Repair)
                .context("missing repair stage")?;
            t.run = new_ticket.clone();
            t.changed = rebased_paths.clone();
            let prove_label = t.reply(&symbiote_core::Reply::Prove(probes), &mut prove_meter);
            t.stages[proof_idx].result = prove_label.to_owned();
            t.stages[proof_idx].meter = prove_meter;
            t.stages[proof_idx].duration_ms = Some(t.stages[proof_idx].duration_ms.unwrap_or(1));
            let verify_label = t.reply(
                &symbiote_core::Reply::Verify {
                    checks: true,
                    probes: verify_probes,
                },
                &mut verify_meter,
            );
            t.stages[repair_idx + 1].result = verify_label.to_owned();
            t.stages[repair_idx + 1].meter = verify_meter;
            t.stages[repair_idx + 1].duration_ms =
                Some(t.stages[repair_idx + 1].duration_ms.unwrap_or(1));
            if let Some(rm) = review_update {
                t.stages[repair_idx + 2].result = "approved".to_owned();
                t.stages[repair_idx + 2].meter = rm;
                t.stages[repair_idx + 2].duration_ms =
                    Some(t.stages[repair_idx + 2].duration_ms.unwrap_or(1));
            }
            t.outcome = Some(Outcome::Ready);
            t.seal = Some(seal(&new_ticket, &candidate, t)?);
            Ok(())
        })?;
        job.base = current.to_owned();
        job.commit = new_commit;
        job.verified_tree = Some(new_tree.clone());
        job.tree = new_tree;
        job.branch = new_branch;
        job.phase = Phase::Preparing;
        Ok(RebaseOutcome::Rebased)
    }

    pub fn pre_rebase_next(&self, workers: &mut dyn crate::Workers) -> Result<Option<Value>> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        if state.suspended.is_some() || !state.jobs.is_empty() {
            return Ok(None);
        }
        let Some(active) = state.delivery.clone() else {
            return Ok(None);
        };
        let Phase::Monitoring(target_head) = active.phase else {
            return Ok(None);
        };
        let Some(mut next_job) = state.queue.first().cloned() else {
            return Ok(None);
        };
        if next_job.phase != Phase::Preparing || next_job.base == target_head {
            return Ok(None);
        }
        let policy = next_job.policy.clone();
        if self.binding().ok().as_ref() != Some(&policy) || !self.clean()? {
            return Ok(None);
        }
        assert!(next_job.id != active.id);
        if self.upstream.is_some() {
            let _ = self.refresh();
        }
        let head = self.base()?.head;
        if head == next_job.base {
            return Ok(None);
        }
        if head != target_head
            && self
                .git(&["merge-base", "--is-ancestor", &target_head, &head])
                .is_err()
        {
            return Ok(None);
        }
        let next_id = next_job.id;
        match self.rebase_delivery(&mut state, &mut next_job, &head, &policy, workers)? {
            RebaseOutcome::Rebased => {
                assert!(next_job.base == head);
                assert!(next_job.verified_tree.as_deref() == Some(next_job.tree.as_str()));
                state.queue[0] = next_job;
                self.save(&state)?;
                Ok(Some(json!({"pre_rebased": next_id, "base": head})))
            }
            outcome_kind => {
                let outcome = match outcome_kind {
                    RebaseOutcome::Rejected => Outcome::Rejected,
                    RebaseOutcome::Stale => Outcome::Stale,
                    RebaseOutcome::Rebased => unreachable!(),
                };
                let trace = self.trace(next_id)?.context("missing trace")?;
                let receipt = Receipt {
                    repository: policy.repository.clone(),
                    outcome,
                    merged: None,
                    gate: Gate::Missing,
                };
                self.update_trace(&trace.run, |t| {
                    t.delivery = Some(receipt.clone());
                    Ok(())
                })?;
                state.queue.remove(0);
                state.finish(self, trace.run, outcome)?;
                Ok(Some(json!({
                    "id": next_id,
                    "outcome": outcome,
                    "delivery": receipt,
                })))
            }
        }
    }
}

fn remap_edit(
    edit: &mut symbiote_core::Edit,
    old_context: &[String],
    old_companions: &[String],
    plan: &crate::Plan,
) -> bool {
    for change in &mut edit.files {
        let Some(path) = old_context.get(change.catalog_slot) else {
            return false;
        };
        let Some(slot) = plan.context.iter().position(|p| p == path) else {
            return false;
        };
        change.catalog_slot = slot;
    }
    let mut slot_map = std::collections::BTreeMap::new();
    let mut promoted = std::collections::BTreeMap::new();
    let mut kept_companions = Vec::with_capacity(edit.companions.len());
    let mut promoted_companions = Vec::new();
    for change in std::mem::take(&mut edit.companions) {
        let Some(path) = change
            .slot
            .checked_sub(1)
            .and_then(|i| old_companions.get(i))
        else {
            return false;
        };
        if let Some(i) = plan.companions.iter().position(|c| &c.path == path) {
            let new_slot = i + 1;
            slot_map.insert(change.slot, new_slot);
            kept_companions.push(symbiote_core::CompanionEdit {
                slot: new_slot,
                before: change.before,
                after: change.after,
            });
        } else if let Some(cat) = plan.context.iter().position(|p| p == path) {
            promoted.insert(change.slot, cat);
            promoted_companions.push(symbiote_core::FileEdit {
                catalog_slot: cat,
                before: change.before,
                after: change.after,
            });
        } else {
            return false;
        }
    }
    let mut kept_additional = Vec::with_capacity(edit.additional.len());
    let mut promoted_additional = Vec::new();
    for change in std::mem::take(&mut edit.additional) {
        if change.slot == 0 {
            kept_additional.push(change);
        } else if let Some(&new_slot) = slot_map.get(&change.slot) {
            kept_additional.push(symbiote_core::CompanionEdit {
                slot: new_slot,
                before: change.before,
                after: change.after,
            });
        } else if let Some(&cat) = promoted.get(&change.slot) {
            promoted_additional.push(symbiote_core::FileEdit {
                catalog_slot: cat,
                before: change.before,
                after: change.after,
            });
        } else {
            return false;
        }
    }
    if !promoted_companions.is_empty() || !promoted_additional.is_empty() {
        let mut combined = Vec::with_capacity(
            promoted_companions.len() + edit.files.len() + promoted_additional.len(),
        );
        combined.extend(promoted_companions);
        combined.extend(std::mem::take(&mut edit.files));
        combined.extend(promoted_additional);
        edit.files = combined;
    }
    edit.companions = kept_companions;
    edit.additional = kept_additional;
    true
}

enum RebaseOutcome {
    Rebased,
    Rejected,
    Stale,
}

impl State {
    fn receipt(&mut self, id: u64, outcome: Outcome, gate: Gate) {
        if outcome == Outcome::Landed && gate == Gate::Failed {
            self.suspended = Some(id);
        }
        self.delivery = if self.queue.is_empty() {
            None
        } else {
            Some(self.queue.remove(0))
        };
    }
}
