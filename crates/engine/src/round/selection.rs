use super::*;
use crate::bugs;
use crate::line::{self, Body, Bug, Place, Row};
use std::collections::BTreeSet;
use symbiote_core::bug::is_miss;
use symbiote_core::line::Waiting;

const PATCH_BYTES_MAX: usize = 32 * 1024;
const STALE: &str = "The earlier patch has not been confirmed on this revision.";
const REFUSED: &str = "The earlier patch was refused by a later review or check.";

#[derive(Default)]
pub(super) struct Selection {
    pub(super) start: Option<Step>,
    pub(super) bug: Option<u64>,
    pub(super) row: Option<u64>,
    pub(super) known: Option<Known>,
}

pub(super) struct Known {
    pub(super) failures: Vec<String>,
    pub(super) approval: Option<Sheet>,
    pub(super) patch: Option<String>,
}

impl Known {
    fn new(repo: &Repo, bug: &Bug, fingerprint: &str) -> Result<Option<Self>> {
        let db = repo.store().open()?;
        let (mut runs, mut finders) = bugs::related(&db, None, Some(fingerprint))?;
        runs.retain(|run| run.fingerprint.as_deref() == Some(fingerprint));
        if !runs.iter().any(Trace::is_reproduced) {
            return Ok(None);
        }
        finders.extend(bug.finder.clone());
        assert!(finders.iter().all(|model| !model.is_empty()));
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
            let judged = run.approval();
            if let Some(meter) = judged.filter(|vote| !vote.is_approved_by(&finders)) {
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

fn fresh<'a>(runs: impl Iterator<Item = &'a Trace>, hunters: &[&'a str]) -> Vec<&'a str> {
    let known: BTreeSet<_> = runs.flat_map(Trace::searchers).collect();
    let is_fresh = |model: &&str| !known.iter().any(|known| known == model);
    let fresh: Vec<_> = hunters.iter().copied().filter(is_fresh).collect();
    assert!(fresh.len() <= hunters.len());
    if fresh.is_empty() {
        hunters.to_vec()
    } else {
        fresh
    }
}

impl Selection {
    pub(super) fn resolve(
        repo: &Repo,
        state: &State,
        plan: &mut Plan,
        hunters: &[&str],
        is_told: bool,
    ) -> Result<Self> {
        let runtime = plan.recipe.runtime;
        let busy = repo.held_files(state)?;
        let fitting = repo.fitting_bugs(runtime, &busy, &plan.editable)?;
        let mut offered = repo.offered(now_ms()?)?;
        offered.retain(|row| row.kind <= Kind::Bug && (row.is_reported || !is_told));
        let mut selected = Self::default();
        let is_first = offered.first().is_some_and(|row| row.is_reported);
        if !is_first && has_seat(Action::Prove, &repo.steps()?) {
            selected.baseline(repo, (state, &busy), plan)?;
        }
        for next in offered {
            if selected.start.is_some() {
                break;
            }
            if next.kind != Kind::Bug {
                selected.follow(repo, plan, &next, &busy, hunters)?;
                continue;
            }
            if !fitting.contains(&next.id) {
                continue;
            }
            let bug = repo.row(next.id)?;
            let runs = bugs::runs_on(&repo.store().open()?, bug.id)?;
            match selected.seen(repo, bug.bug()?, &runs)? {
                Some((target, _)) if busy.contains(&target) => {}
                Some((target, claim)) => {
                    selected.prove(repo, plan, (&bug, &runs), &target, claim)?;
                }
                None => selected.search(repo, plan, (&bug, &runs), &busy, hunters)?,
            }
        }
        assert_eq!(runtime, plan.recipe.runtime);
        let is_placed = selected.bug.is_some() || selected.row.is_some();
        assert_eq!(selected.start.is_some(), is_placed);
        assert!(selected.start.is_some() || selected.known.is_none());
        if let Some(Step::Prove(claim)) = &selected.start {
            assert!(!busy.contains(&plan.target));
            assert!(plan.editable.contains_key(&plan.target));
            plan.keep_to(claim);
        }
        Ok(selected)
    }

    fn follow(
        &mut self,
        repo: &Repo,
        plan: &mut Plan,
        next: &Waiting,
        busy: &BTreeSet<String>,
        hunters: &[&str],
    ) -> Result<()> {
        assert!(self.bug.is_none());
        assert!(self.start.is_none());
        let id = next.id;
        let rows = match repo.above(id) {
            Err(error) if error.is::<serde_json::Error>() => {
                eprintln!("Row {id} can't be read: {error:#}");
                return repo.change(|db| line::withdraw(db, id, Outcome::Interrupted));
            }
            rows => rows?,
        };
        let Some(step) = rows[0].step() else {
            return Ok(());
        };
        assert_eq!(rows[0].id, id);
        assert_eq!(step.action(), Some(next.step));
        let is_so = match &rows[0].body {
            Body::Files(place) if busy.contains(&place.files[0].path) => return Ok(()),
            Body::Files(place) => {
                let is_gone = |file: &Place| !plan.editable.contains_key(&file.path);
                if place.files.iter().any(is_gone) {
                    repo.change(|db| line::find_again(db, &rows[0]))?;
                    return Ok(());
                }
                let runtime = plan.recipe.runtime;
                let found = repo.discover(Some(runtime))?;
                let looks = repo.looks(id)?;
                let is_seen = |run: &&Trace| {
                    run.run.bug.is_some() || run.verdict() != Some(Outcome::Interrupted)
                };
                let pool = fresh(looks.iter().filter(is_seen), hunters);
                let target = &place.files[0].path;
                let mut focused = repo.plan_for_report(found, runtime, target, &pool)?;
                let is_so = repo.rest_on(&mut focused, &rows)?;
                if is_so {
                    *plan = focused;
                }
                is_so
            }
            _ => repo.rest_on(plan, &rows)?,
        };
        if is_so {
            self.start = Some(step);
            self.row = Some(id);
        } else {
            repo.leave_out(id)?;
        }
        assert_eq!(self.row.is_some(), plan.basis.is_some());
        Ok(())
    }

    fn baseline(
        &mut self,
        repo: &Repo,
        (state, busy): (&State, &BTreeSet<String>),
        plan: &mut Plan,
    ) -> Result<()> {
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
            if focused.blocked.contains_key(&key) || busy.contains(&focused.target) {
                continue;
            }
            let claim = Claim {
                title: title.clone(),
                probe,
                existing: Some(path.clone()),
                ..Claim::default()
            };
            assert_eq!(focused.base, plan.base);
            assert!(focused.kept_test.is_none());
            self.bug = repo.change(|db| bugs::adopt(db, &focused, &claim, None, None))?;
            if self.bug.is_some() {
                *plan = focused;
                self.start = Some(Step::Prove(claim));
                break;
            }
        }
        Ok(())
    }

    fn seen(&self, repo: &Repo, bug: &Bug, runs: &[Trace]) -> Result<Option<(String, Claim)>> {
        assert!(self.start.is_none());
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
        (row, runs): (&Row, &[Trace]),
        target: &str,
        claim: Claim,
    ) -> Result<()> {
        let bug = row.bug()?;
        assert!(self.start.is_none());
        assert!(row.outcome.is_none());
        let runtime = plan.recipe.runtime;
        let existing = claim.existing.as_deref();
        let key = journal::claim_fingerprint(target, &claim.probe, existing, &claim.title);
        if plan.blocked.contains_key(&key) || !plan.editable.contains_key(target) {
            return Ok(());
        }
        let lens = runs.last().and_then(|run| run.lens);
        let found = repo.discover(Some(runtime))?;
        let Ok(mut focused) = repo.plan_for_target(found, runtime, target, lens, None) else {
            return Ok(());
        };
        focused.take_back(bug.undo.clone());
        if bug.undo.is_some() && repo.snapshot(&focused).is_err() {
            return Ok(());
        }
        focused.report = row.report().cloned();
        repo.rest_on(&mut focused, &repo.above(row.id)?)?;
        assert_eq!(focused.target, target);
        self.known = Known::new(repo, bug, &key)?;
        self.bug = Some(row.id);
        self.start = Some(Step::Prove(claim));
        *plan = focused;
        Ok(())
    }

    fn search(
        &mut self,
        repo: &Repo,
        plan: &mut Plan,
        (row, runs): (&Row, &[Trace]),
        busy: &BTreeSet<String>,
        hunters: &[&str],
    ) -> Result<()> {
        assert!(row.report().is_some());
        assert!(self.start.is_none());
        let runtime = plan.recipe.runtime;
        let named = row.bug()?.target.as_ref();
        let named = named.filter(|path| plan.editable.contains_key(*path));
        let target = named.unwrap_or(&plan.target).clone();
        if busy.contains(&target) {
            return Ok(());
        }
        let missed = runs.iter().filter(|run| run.verdict().is_some_and(is_miss));
        let pool = fresh(missed, hunters);
        let found = repo.discover(Some(runtime))?;
        *plan = repo.plan_for_report(found, runtime, &target, &pool)?;
        assert!(plan.guards.len() <= learning::GUARDS_MAX);
        plan.report = row.report().cloned();
        self.bug = Some(row.id);
        self.start = Some(match named {
            Some(_) => Step::Hunt,
            None => Step::Locate,
        });
        Ok(())
    }
}
