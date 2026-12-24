use super::*;
use crate::bugs::{self, Bug};
use std::collections::BTreeSet;
use symbiote_core::bug::{Kind, is_miss};
use symbiote_core::knobs::{Trial, Turn};

const PATCH_BYTES_MAX: usize = 32 * 1024;
const STALE: &str = "The earlier patch no longer verifies on this revision.";
const REFUSED: &str = "The earlier patch was refused by a later review or check.";

#[derive(Default)]
pub(super) struct Selection {
    pub(super) start: Option<Step>,
    pub(super) bug: Option<u64>,
    pub(super) known: Option<Known>,
    pub(super) finder: Option<String>,
    pub(super) turn: Option<Turn>,
}

pub(super) struct Known {
    pub(super) failures: Vec<String>,
    pub(super) approval: Option<Sheet>,
    pub(super) patch: Option<String>,
}

impl Known {
    fn new(repo: &Repo, bug: &Bug, fingerprint: &str) -> Result<Option<Self>> {
        let runs = bugs::runs_with(&repo.database()?, fingerprint)?;
        if !runs.iter().any(Trace::is_reproduced) {
            return Ok(None);
        }
        let is_same = |run: &Trace| run.fingerprint.as_deref() == Some(fingerprint);
        assert!(runs.iter().all(is_same));
        let mut failures = Vec::new();
        let (mut approval, mut patch) = (None, None);
        for run in &runs {
            failures.extend(run.objections().cloned());
            let last = run.stages.last().and_then(|s| s.meter.summary.as_ref());
            failures.extend(match run.outcome {
                Some(Outcome::Stale) if last.is_none() => Some(STALE.to_owned()),
                Some(Outcome::Rejected) if last.is_none() => Some(REFUSED.to_owned()),
                _ => None,
            });
            if let Some(meter) = run.approval() {
                let proof = repo.evidence(run.run.id)?;
                approval = Some(Sheet {
                    meter,
                    judge_summaries: proof.map_or_else(Vec::new, |seen| seen.judge_reasons),
                    ..Sheet::default()
                });
            }
            if let (Some(_), Some(made), None) = (&run.delivery, &run.run.proposal, &bug.undo) {
                let from = &run.run.base.head;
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
        Ok(Some(Self {
            failures,
            approval,
            patch,
        }))
    }
}

impl Selection {
    pub(super) fn resolve(
        repo: &Repo,
        state: &State,
        plan: &mut Plan,
        hunters: &[&str],
    ) -> Result<Self> {
        let runtime = plan.recipe.runtime;
        let mut busy = repo.pending_delivery_paths(state);
        busy.extend(state.busy_files().cloned());
        let waiting = repo.waiting_bugs(runtime, &busy, &plan.editable)?;
        let mut selected = Self::default();
        if waiting.first().is_none_or(|bug| bug.kind != Kind::Report) {
            selected.baseline(repo, state, plan)?;
        }
        for next in waiting {
            if selected.start.is_some() {
                break;
            }
            let bug = repo.bug(next.id)?;
            let runs = bugs::runs_on(&repo.database()?, bug.id)?;
            match selected.seen(repo, &bug, &runs)? {
                Some((target, _)) if busy.contains(&target) => {}
                Some((target, claim)) => {
                    selected.prove(repo, plan, (&bug, &runs), &target, claim)?;
                }
                None => selected.search(repo, plan, (&bug, &runs), &busy, hunters)?,
            }
        }
        assert_eq!(runtime, plan.recipe.runtime);
        assert_eq!(selected.start.is_some(), selected.bug.is_some());
        assert!(selected.start.is_some() || selected.known.is_none());
        if let Some(Step::Prove(claim)) = &selected.start {
            assert!(state.busy_files().all(|path| *path != plan.target));
            assert!(plan.editable.contains_key(&plan.target));
            plan.advice.fixed_here.retain(|fixed| *fixed != claim.title);
            let prefix = format!("{} (", claim.title);
            plan.advice
                .open_findings
                .retain(|e| e != &claim.title && !e.starts_with(&prefix));
            assert!(!plan.advice.open_findings.contains(&claim.title));
        }
        Ok(selected)
    }

    pub(super) fn join(&self, trial: Trial, repo: &Repo, plan: &mut Plan) -> Result<()> {
        assert!(plan.turn.is_none());
        assert!(self.turn.is_none() || self.start.is_some());
        let runs = repo.traces(learning::TRAINING_RUNS)?;
        let earlier: Vec<_> = runs.into_iter().filter_map(|run| run.trial).collect();
        let turn = trial.turn(plan.hunter_model.as_deref(), self.turn.as_ref(), &earlier);
        plan.knobs = trial.knobs(turn.side);
        plan.turn = Some(turn);
        Ok(())
    }

    fn baseline(&mut self, repo: &Repo, state: &State, plan: &mut Plan) -> Result<()> {
        assert!(self.start.is_none());
        let failures = state
            .baseline_entry(&plan.key())
            .map(|entry| &entry.failures);
        for [path, title] in failures.into_iter().flatten() {
            if !plan.context.iter().any(|p| p == path) {
                continue;
            }
            let Ok(Some(focused)) = repo.for_test(plan, path) else {
                continue;
            };
            let blob = format!("{}:{path}", plan.base.head);
            let probe = repo.bytes(&["cat-file", "blob", &blob], vec![], PROBE_BYTES_MAX);
            let probe = probe.ok().and_then(|bytes| String::from_utf8(bytes).ok());
            let Some(probe) = probe.filter(|probe| probe.contains(title.as_str())) else {
                continue;
            };
            let key = journal::claim_fingerprint(&focused.target, &probe, Some(path), title);
            if focused.blocked.contains_key(&key)
                || state.busy_files().any(|path| *path == focused.target)
            {
                continue;
            }
            let claim = Claim {
                title: title.clone(),
                probe,
                existing: Some(path.clone()),
                ..Claim::default()
            };
            assert_eq!(focused.base, plan.base);
            assert!(!focused.retain_regression);
            self.bug = repo.adopt(&focused, &claim, None)?;
            if self.bug.is_some() {
                *plan = focused;
                self.start = Some(Step::Prove(claim));
                break;
            }
        }
        Ok(())
    }

    fn seen(&self, repo: &Repo, bug: &Bug, runs: &[Trace]) -> Result<Option<(String, Claim)>> {
        assert!(bug.closed.is_none());
        assert!(self.bug.is_none());
        for run in runs.iter().rev() {
            if run.verdict().is_some_and(is_miss) {
                return Ok(None);
            }
            if let Some(seen) = repo.evidence(run.run.id)? {
                return Ok(Some((run.run.target.clone(), seen.claim)));
            }
        }
        Ok(bug.target.clone().zip(bug.claim.clone()))
    }

    fn prove(
        &mut self,
        repo: &Repo,
        plan: &mut Plan,
        (bug, runs): (&Bug, &[Trace]),
        target: &str,
        claim: Claim,
    ) -> Result<()> {
        assert!(self.start.is_none());
        assert!(bug.closed.is_none());
        let runtime = plan.recipe.runtime;
        let existing = claim.existing.as_deref();
        let key = journal::claim_fingerprint(target, &claim.probe, existing, &claim.title);
        if plan.blocked.contains_key(&key) || !plan.editable.contains_key(target) {
            return Ok(());
        }
        let last = runs.last();
        let (lens, found) = (last.and_then(|run| run.lens), repo.discover(Some(runtime))?);
        let Ok(mut focused) = repo.plan_for_target(found, runtime, target, lens, None) else {
            return Ok(());
        };
        focused.take_back(bug.undo.clone());
        if bug.undo.is_some() && repo.snapshot(&focused).is_err() {
            return Ok(());
        }
        focused.retain_regression &= existing.is_none();
        focused.report.clone_from(&bug.words);
        assert_eq!(focused.target, target);
        self.known = Known::new(repo, bug, &key)?;
        let hunted = runs.iter().rev().find_map(|run| run.finder());
        self.finder = hunted.or(bug.finder.as_ref()).cloned();
        self.turn = last.and_then(|run| run.trial.clone());
        self.bug = Some(bug.id);
        self.start = Some(Step::Prove(claim));
        *plan = focused;
        Ok(())
    }

    fn search(
        &mut self,
        repo: &Repo,
        plan: &mut Plan,
        (bug, runs): (&Bug, &[Trace]),
        busy: &BTreeSet<String>,
        hunters: &[&str],
    ) -> Result<()> {
        assert!(bug.words.is_some());
        assert!(self.start.is_none());
        let runtime = plan.recipe.runtime;
        let named = bug.target.as_ref();
        let named = named.filter(|path| plan.editable.contains_key(*path));
        let target = named.unwrap_or(&plan.target).clone();
        if busy.contains(&target) {
            return Ok(());
        }
        let missed = runs.iter().filter(|run| run.verdict().is_some_and(is_miss));
        let missed: BTreeSet<_> = missed.flat_map(Trace::searchers).collect();
        let is_fresh = |model: &&str| !missed.iter().any(|known| known == model);
        let fresh: Vec<_> = hunters.iter().copied().filter(is_fresh).collect();
        let pool = if fresh.is_empty() { hunters } else { &fresh };
        let found = repo.discover(Some(runtime))?;
        *plan = repo.plan_for_report(found, runtime, &target, pool)?;
        assert!(plan.guards.len() <= learning::GUARDS_MAX);
        plan.report.clone_from(&bug.words);
        self.turn = runs.last().and_then(|run| run.trial.clone());
        self.bug = Some(bug.id);
        self.start = Some(match named {
            Some(_) => Step::Hunt,
            None => Step::Locate,
        });
        Ok(())
    }
}
