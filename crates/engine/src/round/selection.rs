use super::*;
use serde_json::Value;
use std::collections::BTreeSet;
use symbiote_core::knobs::{Trial, Turn};

const PATCH_BYTES_MAX: usize = 32 * 1024;

#[derive(Default)]
pub(super) struct Selection {
    pub(super) claim: Option<Claim>,
    pub(super) known: Option<Known>,
    pub(super) seed: Option<u64>,
    pub(super) finder: Option<String>,
    pub(super) turn: Option<Turn>,
}

pub(super) struct Known {
    pub(super) fingerprint: String,
    pub(super) failures: Vec<String>,
    pub(super) approval: Option<Meter>,
    pub(super) patch: Option<String>,
}

impl Known {
    fn new(repo: &Repo, saved: &state::ProvenBug, reasons: &Value) -> Result<Self> {
        assert!(saved.attempts < state::PROVEN_ATTEMPTS_MAX);
        assert_eq!(saved.fingerprint.len(), 64);
        let mut failures = Vec::new();
        let (mut approval, mut patch) = (None, None);
        for trace in repo.traces(learning::TRAINING_RUNS)?.iter().rev() {
            if trace.fingerprint.as_ref() != Some(&saved.fingerprint) {
                continue;
            }
            failures.extend(trace.objections().cloned());
            approval = trace.approval().or(approval);
            if let (Some(_), Some(made), None) = (&trace.delivery, &trace.run.proposal, &saved.undo)
            {
                let from = &trace.run.base.head;
                let plain = ["diff", "--no-textconv", "--no-ext-diff", "--no-color"];
                let args = [&plain[..], &[from, &made.commit]].concat();
                let diff = repo.bytes(&args, vec![], PATCH_BYTES_MAX).ok();
                patch = diff.and_then(|bytes| String::from_utf8(bytes).ok());
            }
        }
        assert!(
            patch
                .as_ref()
                .is_none_or(|diff| diff.len() <= PATCH_BYTES_MAX)
        );
        failures.extend(saved.last_failure.clone());
        if let Some(meter) = &mut approval {
            meter.judge_summaries = serde_json::from_value(reasons.clone()).unwrap_or_default();
        }
        Ok(Self {
            fingerprint: saved.fingerprint.clone(),
            failures,
            approval,
            patch,
        })
    }
}

impl Selection {
    pub(super) fn resolve(repo: &Repo, state: &State, plan: &mut Plan) -> Self {
        let runtime = plan.recipe.runtime;
        let mut selected = Self::default();
        selected.baseline(repo, state, plan);
        if selected.claim.is_none() {
            let pending = repo.pending_delivery_paths(state);
            let (asked, kept) = state.proven.iter().partition(|bug| bug.undo.is_some());
            selected.proven(repo, state, plan, &pending, asked);
            if selected.claim.is_none() {
                selected.simulator(repo, state, plan, &pending);
            }
            if selected.claim.is_none() {
                selected.proven(repo, state, plan, &pending, kept);
            }
        }
        assert_eq!(runtime, plan.recipe.runtime);
        assert!(selected.claim.is_some() || selected.seed.is_none());
        assert!(selected.claim.is_some() || selected.known.is_none());
        assert!(selected.known.is_none() || selected.seed.is_none());
        if let Some(claim) = &selected.claim {
            assert!(state.jobs.iter().all(|j| j.ticket.target != plan.target));
            assert!(plan.editable.contains_key(&plan.target));
            plan.advice.fixed_here.retain(|fixed| *fixed != claim.title);
            let prefix = format!("{} (", claim.title);
            plan.advice
                .open_findings
                .retain(|e| e != &claim.title && !e.starts_with(&prefix));
            assert!(!plan.advice.open_findings.contains(&claim.title));
        }
        selected
    }

    pub(super) fn join(&self, trial: Trial, repo: &Repo, plan: &mut Plan) -> Result<()> {
        assert!(plan.turn.is_none());
        assert!(self.turn.is_none() || self.claim.is_some());
        let runs = repo.traces(learning::TRAINING_RUNS)?;
        let earlier: Vec<_> = runs.into_iter().filter_map(|run| run.trial).collect();
        let turn = trial.turn(plan.hunter_model.as_deref(), self.turn.as_ref(), &earlier);
        plan.knobs = trial.knobs(turn.side);
        plan.turn = Some(turn);
        Ok(())
    }

    fn baseline(&mut self, repo: &Repo, state: &State, plan: &mut Plan) {
        if let Some(entry) = state.baseline_entry(&plan.key()) {
            for [path, title] in &entry.failures {
                if !plan.context.iter().any(|p| p == path) {
                    continue;
                }
                let Ok(Some(focused)) = repo.for_test(plan, path) else {
                    continue;
                };
                if state.jobs.iter().any(|j| j.ticket.target == focused.target) {
                    continue;
                }
                let Ok(raw) = repo.bytes(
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
                assert_eq!(focused.base, plan.base);
                assert!(!focused.retain_regression);
                assert!(probe.len() <= PROBE_BYTES_MAX);
                *plan = focused;
                self.claim = Some(symbiote_core::Claim {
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
    }

    fn simulator(
        &mut self,
        repo: &Repo,
        state: &State,
        plan: &mut Plan,
        pending_paths: &BTreeSet<String>,
    ) {
        assert!(self.claim.is_none());
        let runtime = plan.recipe.runtime;
        let mut queue: Vec<_> = state.sim_claims.iter().collect();
        queue.sort_by_key(|sim| std::cmp::Reverse(sim.claim.severity));
        for sim in queue {
            if sim.runtime != runtime
                || state.jobs.iter().any(|j| j.ticket.target == sim.target)
                || pending_paths.contains(&sim.target)
                || !plan.editable.contains_key(&sim.target)
            {
                continue;
            }
            let fp =
                journal::claim_fingerprint(&sim.target, &sim.claim.probe, None, &sim.claim.title);
            if plan.blocked.contains_key(&fp) {
                continue;
            }
            if let Ok(inv) = repo.discover(Some(runtime))
                && let Ok(focused) = repo.plan_for_target(inv, runtime, &sim.target, None, None)
            {
                *plan = focused;
                assert_eq!(plan.target, sim.target);
                assert!(!pending_paths.contains(&plan.target));
                self.seed = Some(sim.seed);
                self.claim = Some(sim.claim.clone());
                self.finder.clone_from(&sim.finder);
                break;
            }
        }
    }

    fn proven(
        &mut self,
        repo: &Repo,
        state: &State,
        plan: &mut Plan,
        pending_paths: &BTreeSet<String>,
        bugs: Vec<&state::ProvenBug>,
    ) {
        assert!(self.claim.is_none());
        assert!(self.seed.is_none());
        let runtime = plan.recipe.runtime;
        let Ok(overspent) = repo.overspent() else {
            return;
        };
        for saved in bugs {
            let bug = (saved.fingerprint.clone(), saved.undo.clone());
            if saved.runtime != runtime
                || saved.base.branch != plan.base.branch
                || saved.attempts >= state::PROVEN_ATTEMPTS_MAX
                || state.jobs.iter().any(|j| j.ticket.target == saved.target)
                || pending_paths.contains(&saved.target)
                || plan.blocked.contains_key(&saved.fingerprint)
                || overspent.contains(&bug)
                || !plan.editable.contains_key(&saved.target)
            {
                continue;
            }
            let Some((claim, reasons)) = evidence(repo, saved) else {
                continue;
            };
            let origin = repo.trace(saved.id).ok().flatten();
            let saved_lens = origin.as_ref().and_then(|t| t.lens);
            if let Ok(inv) = repo.discover(Some(runtime))
                && let Ok(mut focused) =
                    repo.plan_for_target(inv, runtime, &saved.target, saved_lens, None)
            {
                focused.take_back(saved.undo.clone());
                if saved.undo.is_some() && repo.snapshot(&focused).is_err() {
                    continue;
                }
                *plan = focused;
                assert_eq!(plan.target, saved.target);
                assert!(!pending_paths.contains(&plan.target));
                self.known = Known::new(repo, saved, &reasons).ok();
                self.turn = origin.and_then(|t| t.trial);
                self.claim = Some(claim);
                break;
            }
        }
    }
}

fn evidence(repo: &Repo, saved: &state::ProvenBug) -> Option<(Claim, Value)> {
    assert!(saved.id > 0);
    let info = repo.inspect(saved.id, true).ok()?;
    let evidence = &info["evidence"];
    let proofs = [
        &evidence["candidate"]["proof"],
        &evidence["proof"],
        evidence,
    ];
    let proof = proofs.into_iter().find(|p| p["claim"].is_object())?;
    let claim = Claim::deserialize(&proof["claim"]).ok()?;
    let fingerprint = journal::claim_fingerprint(
        &saved.target,
        &claim.probe,
        claim.existing.as_deref(),
        &claim.title,
    );
    assert_eq!(saved.fingerprint.len(), fingerprint.len());
    (fingerprint == saved.fingerprint).then(|| (claim, proof["judge_reasons"].clone()))
}
