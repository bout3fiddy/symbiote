pub mod acceptance;
mod git;
mod journal;
mod learning;
mod report;
pub use journal::{Check, Meter, Trace};
pub use learning::Guidance;
mod remote;
pub use remote::{Access, Connection, connect, storage_home};
pub mod process;
mod profile;
mod project;
pub use profile::{Choice, Recipe, Runtime};
pub use project::Inventory;
pub const PROBE_BYTES_MAX: usize = 32 * 1024;
mod state;

pub use git::{Base, Repo};
pub use journal::now as now_ms;
pub use project::{Patch, Plan, RUNNER, Snapshot, neighbor_candidates, probe_isolates_suite};
pub use state::{Proposal, ProvenBug, Record, SiblingSeed, SimClaim, State, Ticket, atomic};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use symbiote_core::{
    Action, Candidate, Decision, Disposition, Limit, Outcome, Reply, Step, decide,
};

#[derive(Debug)]
pub struct BudgetStop(pub &'static str);

impl std::fmt::Display for BudgetStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "provider budget paused ({})", self.0)
    }
}

impl std::error::Error for BudgetStop {}

pub trait Workers {
    fn hunters(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&[], &[])
    }
    fn choose(&mut self, _: &[Choice], _: &mut Meter) -> Result<Runtime> {
        anyhow::bail!("pick a runtime with --runtime")
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        meter: &mut Meter,
    ) -> Result<Reply>;
}

pub struct Options<'a> {
    pub github: Option<acceptance::Preflight>,
    pub day: u64,
    pub rounds_per_day: u32,
    pub auto_land: bool,
    pub runtime: Option<Runtime>,
    pub agent: Option<&'a Path>,
    pub stop: fn() -> bool,
}

#[derive(Serialize, Debug)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Reserved { id: u64, path: String },
    Dispatch { id: u64, action: Action },
    Finished { run: Record },
    Budget { day: u64, rounds: u32 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: u64,
    decision: Decision,
}

fn consult(
    root: &Path,
    exe: &Path,
    ticket: &Ticket,
    candidate: &Candidate,
    plan: &Plan,
) -> Result<Decision> {
    let payload = serde_json::json!({"version":1,"event":"proposal","run":ticket,"candidate":candidate,"companions":plan.companions.iter().map(|f|&f.path).collect::<Vec<_>>(),"guidance":plan.advice});
    let bytes = process::run(
        Command::new(exe)
            .current_dir(root)
            .env_remove("BOAT_API_KEY")
            .env_remove("BOAT_PRIVATE_KEY"),
        serde_json::to_vec(&payload)?,
        4096,
        120,
    )?;
    let answer: Answer = serde_json::from_slice(&bytes)
        .context("expected {\"id\":number,\"decision\":\"land|hold|decline\"}")?;
    ensure!(answer.id == ticket.id, "agent returned the wrong run id");
    Ok(answer.decision)
}

pub struct Controller<'a> {
    pub repo: &'a Repo,
    pub options: Options<'a>,
    pub emit: &'a mut dyn FnMut(Event),
}

impl Controller<'_> {
    pub fn round(&mut self, workers: &mut impl Workers) -> Result<Option<Record>> {
        let parallel = self.options.github.is_some();
        let mut lock = self.repo.transaction(parallel)?;
        let mut state = self.repo.state()?;
        if parallel {
            ensure!(state.active.is_none(), "unfinished operation");
            if state.queue.len() + state.jobs.len() >= state::HISTORY_MAX {
                return Ok(None);
            }
        } else {
            state.idle()?;
        }
        ensure!(
            !self.repo.automatic()? || self.options.github.is_some(),
            "GitHub preflight required"
        );
        let day = self.options.day;
        match state.budget.reserve(day, self.options.rounds_per_day) {
            Ok(()) => {}
            Err(Limit::DailyRounds) => {
                (self.emit)(Event::Budget {
                    day,
                    rounds: state.budget.rounds,
                });
                return Ok(None);
            }
            Err(Limit::ClockMovedBack) => anyhow::bail!("system day precedes the last reservation"),
        }
        if self.options.github.is_none() {
            self.repo.refresh()?;
        }
        let inventory = self.repo.discover(self.options.runtime)?;
        if let Some(ready) = &self.options.github {
            ensure!(
                !self.options.auto_land
                    && self.options.agent.is_none()
                    && !inventory.guidance.proposals_only
                    && inventory.base.head == ready.head
                    && inventory.base.branch == ready.policy.branch
                    && self.repo.clean()?,
                "GitHub preflight changed"
            );
        }
        ensure!(
            !inventory.is_harness,
            "self-repair of the harness is disabled"
        );
        ensure!(
            !(self.options.auto_land && inventory.guidance.proposals_only),
            "policy requires proposals only"
        );
        state.sequence = state.sequence.checked_add(1).context("run id exhausted")?;
        let id = state.sequence;
        let mut ticket = Ticket {
            id,
            base: inventory.base.clone(),
            target: String::new(),
            proposal: None,
        };
        let runtime = if let Some(rt) = inventory.selection(&state) {
            rt
        } else {
            self.intent(&mut state, &ticket, Action::Discover)?;
            let mut meter = Meter::default();
            let result = workers.choose(&inventory.choices, &mut meter);
            self.repo
                .measured(&ticket, meter, result.as_ref().map(|_| None))?;
            if result.is_err() {
                let run = state.finish(self.repo, ticket, Outcome::Interrupted)?;
                (self.emit)(Event::Finished { run: run.clone() });
                return Ok(Some(run));
            }
            result?
        };
        let (hunters_break, hunters_guards) = workers.hunters();
        let mut plan = self.repo.plan_with_hunters(
            inventory,
            runtime,
            &state.revision,
            state.cursor,
            hunters_break,
            hunters_guards,
            now_ms()?,
        )?;
        let mut red_claim: Option<symbiote_core::Claim> = None;
        let mut resumed_proven: Option<String> = None;
        let mut resumed_failure: Option<String> = None;
        let mut consumed_seed: Option<u64> = None;
        if let Some(entry) = state.baseline_entry(&plan.key()) {
            for [path, title] in &entry.failures {
                if !plan.context.iter().any(|p| p == path) {
                    continue;
                }
                let Ok(Some(focused)) = self.repo.for_test(&plan, path) else {
                    continue;
                };
                if state.jobs.iter().any(|j| j.ticket.target == focused.target) {
                    continue;
                }
                let Ok(raw) = self.repo.bytes(
                    &["cat-file", "blob", &format!("{}:{path}", plan.base.head)],
                    vec![],
                    PROBE_BYTES_MAX,
                ) else {
                    continue;
                };
                let Ok(probe) = String::from_utf8(raw) else {
                    continue;
                };
                if !probe.contains(title.as_str()) {
                    continue;
                }
                let key =
                    journal::claim_fingerprint(&focused.target, &probe, Some(path.as_str()), title);
                if focused.blocked.contains_key(&key) {
                    continue;
                }
                plan = focused;
                red_claim = Some(symbiote_core::Claim {
                    title: title.clone(),
                    probe,
                    existing: Some(path.clone()),
                    kind: None,
                    severity: None,
                    claim: None,
                    evidence: None,
                });
                break;
            }
        }
        let pending_paths = self.repo.pending_delivery_paths(&state);
        if red_claim.is_none() {
            for sim in &state.sim_claims {
                if sim.runtime != runtime
                    || state.jobs.iter().any(|j| j.ticket.target == sim.target)
                    || pending_paths.contains(&sim.target)
                    || !plan.editable.contains_key(&sim.target)
                {
                    continue;
                }
                let fp = journal::claim_fingerprint(
                    &sim.target,
                    &sim.claim.probe,
                    None,
                    &sim.claim.title,
                );
                if plan.blocked.contains_key(&fp) {
                    continue;
                }
                if let Ok(inv) = self.repo.discover(Some(runtime))
                    && let Ok(focused) =
                        self.repo
                            .plan_for_target(inv, runtime, &sim.target, None, None)
                {
                    plan = focused;
                    consumed_seed = Some(sim.seed);
                    red_claim = Some(sim.claim.clone());
                    break;
                }
            }
        }
        if red_claim.is_none() {
            for saved in &state.proven {
                if saved.runtime != runtime
                    || saved.base.branch != plan.base.branch
                    || saved.attempts >= state::PROVEN_ATTEMPTS_MAX
                    || state.jobs.iter().any(|j| j.ticket.target == saved.target)
                    || pending_paths.contains(&saved.target)
                    || plan.blocked.contains_key(&saved.fingerprint)
                    || !plan.editable.contains_key(&saved.target)
                {
                    continue;
                }
                let Ok(info) = self.repo.inspect(saved.id, true) else {
                    continue;
                };
                let claim_val = info["evidence"]["candidate"]["proof"]["claim"]
                    .as_object()
                    .or_else(|| info["evidence"]["proof"]["claim"].as_object());
                let Some(obj) = claim_val else {
                    continue;
                };
                let Ok(claim) = serde_json::from_value::<symbiote_core::Claim>(
                    serde_json::Value::Object(obj.clone()),
                ) else {
                    continue;
                };
                let saved_lens = self
                    .repo
                    .trace(saved.id)
                    .ok()
                    .flatten()
                    .and_then(|t| t.lens);
                if let Ok(inv) = self.repo.discover(Some(runtime))
                    && let Ok(focused) =
                        self.repo
                            .plan_for_target(inv, runtime, &saved.target, saved_lens, None)
                {
                    plan = focused;
                    resumed_proven = Some(saved.fingerprint.clone());
                    resumed_failure = saved.last_failure.clone();
                    red_claim = Some(claim);
                    break;
                }
            }
        }
        if let Some(claim) = &red_claim {
            let prefix = format!("{} (", claim.title);
            plan.advice
                .open_findings
                .retain(|e| e != &claim.title && !e.starts_with(&prefix));
        }
        if red_claim.is_none() && state.jobs.iter().any(|j| j.ticket.target == plan.target) {
            return Ok(None);
        }
        let mut snapshot = self.repo.snapshot(&plan)?;
        state.changes = plan.changes.clone();
        state.changes_break = plan.changes_break.clone();
        if let Some(removed) = plan.removed_checks.clone() {
            state.removed_checks = removed;
        }
        if plan.lens == symbiote_core::Lens::Guards {
            state.changes.retain(|p| p != &plan.target);
        } else {
            state.changes_break.retain(|p| p != &plan.target);
        }
        if red_claim.is_none() {
            if plan.reset_visits {
                state.visited.clear();
            }
            state.visited.insert(plan.visit);
            state.revision = plan.key();
            state.cursor = (plan.cursor + 1) % plan.targets;
        }
        ticket.target.clone_from(&plan.target);
        state.active = Some(state::Intent {
            ticket: ticket.clone(),
            action: Action::Plan,
            lens: Some(plan.lens),
            model: plan.hunter_model.clone(),
        });
        self.repo.save(&state)?;
        let mut step = if let Some(claim) = red_claim {
            self.repo.update_trace(&ticket, |trace| {
                trace.planned(&ticket, &plan, true);
                trace.title = Some(claim.title.clone());
                trace.fingerprint = Some(journal::claim_fingerprint(
                    &plan.target,
                    &claim.probe,
                    claim.existing.as_deref(),
                    &claim.title,
                ));
                Ok(())
            })?;
            Step::Prove(claim)
        } else {
            self.repo.update_trace(&ticket, |trace| {
                trace.planned(&ticket, &plan, plan.guards.is_empty());
                Ok(())
            })?;
            if plan.guards.is_empty() {
                Step::Hunt
            } else {
                Step::Baseline
            }
        };
        (self.emit)(Event::Reserved {
            id,
            path: plan.target.clone(),
        });
        let mut retries = symbiote_core::Retries::default();
        let mut correction = None;
        let mut last_repair_failure: Option<String> = None;
        let mut finder: Option<String> = None;
        let mut author: Option<String> = None;
        let mut approved_proof: Option<symbiote_core::Proof> = None;
        let mut mutant_warning: Option<String> = None;
        let mut failed_edit_hashes = std::collections::BTreeSet::<String>::new();
        let mut last_edit_hash: Option<String> = None;
        let mut last_sibling_seed: Option<state::SiblingSeed> = None;
        let outcome = loop {
            if let Step::Stop(outcome) = step {
                break outcome;
            }
            if (self.options.stop)() {
                break Outcome::Interrupted;
            }
            if !parallel && self.repo.base()? != plan.base {
                break Outcome::Stale;
            }
            let action = step.action().context("terminal step")?;
            self.intent(&mut state, &ticket, action)?;
            if let Step::Publish(candidate) = step {
                break self.publish(&mut state, &mut ticket, &plan, &snapshot, &candidate)?;
            }
            let exclude_models = match &step {
                Step::Judge(_) => finder.iter().cloned().collect(),
                Step::Review(_) => finder.iter().chain(&author).cloned().collect(),
                _ => vec![],
            };
            let baseline_before = match &step {
                Step::Verify(_) => state
                    .baseline_entry(&plan.key())
                    .filter(|entry| !entry.unparsed)
                    .map(|entry| entry.failures.clone()),
                _ => None,
            };
            let mut meter = Meter {
                correction: correction.take(),
                exclude_models,
                baseline_before,
                mutant_warning: if matches!(step, Step::Review(_)) {
                    mutant_warning.clone()
                } else {
                    None
                },
                ..Default::default()
            };
            let mut result = if parallel {
                state
                    .jobs
                    .push(state.active.take().context("missing worker intent")?);
                self.repo.save(&state)?;
                drop(lock);
                let result = workers.execute(&step, &plan, &snapshot, &mut meter);
                lock = self.repo.transaction(true)?;
                state = self.repo.state()?;
                ensure!(state.active.is_none(), "unexpected pending operation");
                let index = state
                    .jobs
                    .iter()
                    .position(|j| j.ticket.id == id && j.action == action)
                    .context("lost job")?;
                state.active = Some(state.jobs.remove(index));
                result
            } else {
                workers.execute(&step, &plan, &snapshot, &mut meter)
            };
            if let Ok(Reply::Recurrence(claim)) = &result
                && let Some(path) = &claim.existing
            {
                if let Some(focused) = self.repo.for_test(&plan, path)? {
                    plan = focused;
                    snapshot = self.repo.snapshot(&plan)?;
                    ticket.target.clone_from(&plan.target);
                    self.repo.update_trace(&ticket, |trace| {
                        trace.planned(&ticket, &plan, false);
                        Ok(())
                    })?;
                } else {
                    meter.reason = Some("unknown_test_owner".to_owned());
                    result = Ok(Reply::Baseline(false));
                }
            }
            if let Some((failures, unparsed)) = meter.baseline_observed.take() {
                state.record_baseline(plan.key(), failures, unparsed);
                self.repo.save(&state)?;
            }
            if matches!(step, Step::Hunt) && matches!(result, Ok(Reply::Hunt(Some(_)))) {
                finder = meter.model.clone();
            }
            let repaired_paths = if matches!(step, Step::Repair(_))
                && let Ok(Reply::Repair(Some(edit))) = &result
                && let Some(patches) = snapshot.patched(&plan, edit)
            {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                for p in &patches {
                    h.update(p.path.as_bytes());
                    h.update(b"\0");
                    h.update(symbiote_core::mutant::normalized_text(&p.contents).as_bytes());
                    h.update(b"\0");
                }
                let digest = format!("{:x}", h.finalize());
                if failed_edit_hashes.contains(&digest) {
                    meter.reason = Some("duplicate_edit".into());
                    meter.correction = Some(serde_json::json!({
                        "patch_error": "proposed edit matches a prior failed attempt; try a different fix"
                    }));
                    result = Ok(Reply::Repair(None));
                    None
                } else {
                    author = meter.model.clone();
                    last_edit_hash = Some(digest);
                    mutant_warning = meter.mutant_warning.take();
                    let mut symbols = Vec::new();
                    for p in &patches {
                        if let Ok(orig) = std::fs::read_to_string(snapshot.path().join(&p.path)) {
                            for sym in
                                symbiote_core::mutant::extract_diff_symbols(&orig, &p.contents, 8)
                            {
                                if !symbols.contains(&sym) && symbols.len() < 8 {
                                    symbols.push(sym);
                                }
                            }
                        }
                    }
                    if let Step::Repair(proof) = &step {
                        last_sibling_seed = Some(state::SiblingSeed {
                            source_target: plan.target.clone(),
                            title: proof.claim.title.clone(),
                            rule_id: None,
                            summary: edit.invariant.clone(),
                            lens: plan.lens,
                            symbols,
                        });
                    }
                    Some(patches.into_iter().map(|p| p.path).collect::<Vec<_>>())
                }
            } else {
                None
            };
            if matches!(step, Step::Review(_))
                && matches!(result, Ok(Reply::Review(true)))
                && let Some(seed) = last_sibling_seed.as_mut()
            {
                if seed.rule_id.is_none() {
                    seed.rule_id = meter.rule_id.clone();
                }
                if seed.summary.is_none() {
                    seed.summary = meter
                        .summary
                        .as_deref()
                        .map(|s| s.chars().take(400).collect());
                }
            }
            let mut judge_reasons_next: Vec<String> = vec![];
            if matches!(step, Step::Judge(_))
                && matches!(result, Ok(Reply::Judge(true)))
                && let Step::Judge(proof) = &step
            {
                judge_reasons_next = std::mem::take(&mut meter.judge_summaries);
                let mut saved_proof = proof.clone();
                saved_proof.judge_reasons = judge_reasons_next.clone();
                approved_proof = Some(saved_proof);
            }
            if matches!(step, Step::Repair(_) | Step::Verify(_) | Step::Review(_)) {
                let failed = match (&step, &result) {
                    (Step::Repair(_), Ok(Reply::Repair(None))) => true,
                    (Step::Verify(_), Ok(Reply::Verify { checks, probes })) => {
                        !checks
                            || probes
                                .iter()
                                .any(|o| !matches!(o, symbiote_core::Observation::Pass))
                    }
                    (Step::Review(_), Ok(Reply::Review(false))) => true,
                    _ => false,
                };
                if failed {
                    if matches!(step, Step::Verify(_))
                        && let Some(h) = last_edit_hash.take()
                    {
                        failed_edit_hashes.insert(h);
                    }
                    let diag = meter
                        .correction
                        .as_ref()
                        .and_then(|c| {
                            c.get("patch_error")
                                .or_else(|| c.get("check_diagnostic"))
                                .or_else(|| c.get("probe"))
                                .or_else(|| c.get("review_summary"))
                                .map(|v| match v {
                                    serde_json::Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                        })
                        .or_else(|| meter.reason.clone());
                    if let Some(d) = diag {
                        let clipped: String = d.chars().take(600).collect();
                        if !clipped.is_empty() {
                            last_repair_failure = Some(clipped);
                        }
                    }
                }
            }
            if let Ok(Reply::Hunt(Some(claim))) = &result
                && let Some(other) = plan
                    .blocked
                    .get(&journal::fingerprint(&plan.target, &claim.probe))
            {
                meter.reason = Some(format!("same_as_{other}"));
                result = Ok(Reply::KnownFinding);
            }
            let revise = result
                .as_ref()
                .ok()
                .and_then(|r| retries.correction(&step, r));
            if revise.is_some() {
                let prior = match &step {
                    Step::Prove(claim) => serde_json::json!({"repair_probe":claim}),
                    Step::Review(candidate) | Step::Verify(candidate) => {
                        serde_json::json!({"replace_patch":candidate.edit})
                    }
                    _ => serde_json::json!({"invalid_edit":true}),
                };
                let (
                    probe_output,
                    check_diagnostic,
                    failed_tests,
                    failed_guard,
                    review_summary,
                    patch_error,
                ) = match &meter.correction {
                    Some(serde_json::Value::Object(map)) => (
                        map.get("probe").cloned().unwrap_or(serde_json::Value::Null),
                        map.get("check_diagnostic")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                        map.get("failed_tests")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!([])),
                        map.get("failed_guard")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                        map.get("review_summary")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                        map.get("patch_error")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                    ),
                    other => (
                        other.clone().unwrap_or(serde_json::Value::Null),
                        serde_json::Value::Null,
                        serde_json::json!([]),
                        serde_json::Value::Null,
                        serde_json::Value::Null,
                        serde_json::Value::Null,
                    ),
                };
                correction = Some(serde_json::json!({
                    "prior": prior,
                    "reason": meter.reason,
                    "review_rejection": matches!(step, Step::Review(_)).then_some(&meter.reason),
                    "review_summary": review_summary,
                    "patch_error": patch_error,
                    "checks": meter.checks,
                    "probe_output": probe_output,
                    "check_diagnostic": check_diagnostic,
                    "failed_tests": failed_tests,
                    "failed_guard": failed_guard,
                }));
            }
            let diff_pass = meter.differential_pass;
            self.repo
                .measured(&ticket, meter, result.as_ref().map(Some))?;
            if let Some(paths) = repaired_paths {
                self.repo.update_trace(&ticket, |trace| {
                    trace.changed = paths;
                    Ok(())
                })?;
            }
            if let Some(next) = revise {
                step = next;
                continue;
            }
            if result.is_err() {
                break Outcome::Interrupted;
            }
            let reply = result?;
            if let Reply::Verify { checks: true, .. } = &reply
                && !diff_pass
                && state.baseline != plan.key()
            {
                state.record_baseline(plan.key(), vec![], false);
                self.repo.save(&state)?;
            }
            if matches!(reply, Reply::Baseline(true)) && plan.guards.is_empty() {
                state.record_baseline(plan.key(), vec![], false);
                self.repo.save(&state)?;
            }
            step = step
                .advance(reply)
                .map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
            if let Step::Repair(proof) = &mut step {
                if !judge_reasons_next.is_empty() {
                    proof.judge_reasons = judge_reasons_next;
                }
                if let Some(prior_fail) = resumed_failure.take()
                    && correction.is_none()
                {
                    correction = Some(serde_json::json!({
                        "prior_attempt_failure": prior_fail
                    }));
                }
            }
            let evidence = match &step {
                Step::Prove(claim) => Some(serde_json::json!({"run":ticket,"claim":claim})),
                Step::Judge(proof) => Some(serde_json::json!({"run":ticket,"proof":proof})),
                Step::Verify(candidate) => {
                    Some(serde_json::json!({"run":ticket,"candidate":candidate}))
                }
                _ => None,
            };
            if let Some(value) = evidence {
                state::atomic(
                    &self.repo.state_dir,
                    &format!("proof-{id}.json"),
                    &serde_json::to_vec_pretty(&value)?,
                )?;
            }
        };
        if let Some(seed) = consumed_seed
            && outcome != Outcome::Interrupted
        {
            state.clear_sim_claim(seed);
        }
        if let Some(proof) = approved_proof {
            let fp = journal::claim_fingerprint(
                &plan.target,
                &proof.claim.probe,
                proof.claim.existing.as_deref(),
                &proof.claim.title,
            );
            if matches!(
                outcome,
                Outcome::NoRepair | Outcome::Regression | Outcome::Rejected
            ) {
                state.record_proven(state::ProvenBug {
                    id: ticket.id,
                    base: plan.base.clone(),
                    runtime,
                    target: plan.target.clone(),
                    title: proof.claim.title,
                    fingerprint: fp,
                    attempts: 1,
                    last_failure: last_repair_failure,
                });
            } else if matches!(
                outcome,
                Outcome::Ready | Outcome::Landed | Outcome::Unproven | Outcome::Refuted
            ) {
                state.clear_proven(&fp);
            }
        } else if let Some(fp) = resumed_proven
            && matches!(outcome, Outcome::Unproven | Outcome::Refuted)
        {
            state.clear_proven(&fp);
        }
        if matches!(outcome, Outcome::Ready | Outcome::Landed)
            && let Some(seed) = last_sibling_seed
        {
            state.record_sibling_seed(seed);
        }
        if outcome == Outcome::Ready
            && let Some(ready) = &self.options.github
        {
            let job = acceptance::Delivery::prepare(self.repo, &ticket, ready.policy.clone())?;
            if state.delivery.is_none() {
                state.delivery = Some(job);
            } else {
                state.queue.push(job);
            }
        }
        let record = state.finish(self.repo, ticket, outcome)?;
        (self.emit)(Event::Finished {
            run: record.clone(),
        });
        Ok(Some(record))
    }

    fn intent(&mut self, state: &mut State, ticket: &Ticket, action: Action) -> Result<()> {
        let (lens, model) = state
            .active
            .as_ref()
            .map(|a| (a.lens, a.model.clone()))
            .unwrap_or((None, None));
        state.begin_with(self.repo, ticket, action, lens, model)?;
        (self.emit)(Event::Dispatch {
            id: ticket.id,
            action,
        });
        Ok(())
    }

    fn publish(
        &mut self,
        state: &mut State,
        ticket: &mut Ticket,
        plan: &Plan,
        snapshot: &Snapshot,
        candidate: &Candidate,
    ) -> Result<Outcome> {
        let changes = snapshot
            .changes(plan, candidate)
            .context("edit no longer matches")?;
        let paths = changes.iter().map(|p| p.path.clone()).collect();
        let result = self.repo.publish(&plan.base, changes, ticket.id);
        self.repo
            .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
        let (branch, commit) = result?;
        ticket.proposal = Some(Proposal {
            title: candidate.proof.claim.title.clone(),
            branch,
            commit: commit.clone(),
        });
        self.repo.update_trace(ticket, |trace| {
            trace.changed = paths;
            trace.seal = Some(acceptance::seal(ticket, candidate, trace)?);
            Ok(())
        })?;
        if (self.options.stop)() || self.options.github.is_some() {
            return Ok(Outcome::Ready);
        }
        let answer = if let Some(exe) = self.options.agent {
            self.intent(state, ticket, Action::Consult)?;
            let answer = consult(&self.repo.root, exe, ticket, candidate, plan);
            let meter = Meter {
                reason: answer
                    .as_ref()
                    .ok()
                    .map(|d| format!("{d:?}").to_lowercase()),
                ..Default::default()
            };
            self.repo
                .measured(ticket, meter, answer.as_ref().map(|_| None))?;
            Some(answer?)
        } else {
            None
        };
        let live = self.repo.base()? == plan.base && self.repo.upstream_current()?;
        let clean = self.options.auto_land && !(self.options.stop)() && self.repo.clean()?;
        Ok(match decide(self.options.auto_land, answer, live, clean) {
            Disposition::Branch => Outcome::Ready,
            Disposition::Decline => Outcome::Declined,
            Disposition::Stale => Outcome::Stale,
            Disposition::FastForward => {
                self.intent(state, ticket, Action::Land)?;
                let result = self.repo.land(&plan.base, &commit);
                self.repo
                    .measured(ticket, Meter::default(), result.as_ref().map(|_| None))?;
                result?;
                let _ = self.repo.record_simulation_mutant(&commit);
                Outcome::Landed
            }
        })
    }
}
