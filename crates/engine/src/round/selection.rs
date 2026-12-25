use super::*;
use crate::bugs;
use crate::line::{self, Body, Bug, Place, Row};
use std::collections::BTreeSet;
use std::fs;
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

fn fresh<'a>(known: &BTreeSet<String>, hunters: &[&'a str]) -> Vec<&'a str> {
    let is_fresh = |model: &&str| !known.contains(*model);
    let fresh: Vec<_> = hunters.iter().copied().filter(is_fresh).collect();
    assert!(fresh.len() <= hunters.len());
    let fresh = if fresh.is_empty() {
        hunters.to_vec()
    } else {
        fresh
    };
    assert_eq!(fresh.is_empty(), hunters.is_empty());
    fresh
}

impl Selection {
    pub(super) fn resolve(
        repo: &Repo,
        state: &State,
        plan: &mut Plan,
        hunters: &[&str],
        is_told: bool,
        tried: &mut Option<Tried>,
    ) -> Result<Self> {
        let runtime = plan.recipe.runtime;
        let busy = repo.held_files(state)?;
        let mut offered = repo.offered(now_ms()?)?;
        offered.retain(|row| row.kind <= Kind::Bug && (row.is_reported || !is_told));
        let seen = offered.iter().map(|row| row.id).collect();
        let mut selected = Self::default();
        let is_first = offered.first().is_some_and(|row| row.is_reported);
        if !is_first && has_seat(Action::Prove, &repo.steps()?) {
            selected.baseline(repo, (state, &busy), plan)?;
        }
        for next in offered {
            if selected.start.is_some() {
                break;
            }
            *tried = Some(Tried::Row(next));
            match next.kind {
                Kind::Bug => selected.take_up(repo, plan, next.id, &busy, hunters)?,
                _ => selected.follow(repo, plan, &next, &busy, hunters)?,
            }
        }
        if selected.start.is_none() && !is_told {
            let again = repo.look_once_more(&seen, &busy, hunters)?;
            if let Some(next) = again {
                *tried = Some(Tried::Row(next));
                selected.follow(repo, plan, &next, &busy, hunters)?;
            }
        }
        tried.take_if(|_| selected.start.is_none());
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
        let rows = repo.above(id)?;
        let Some(mut step) = rows[0].step() else {
            return Ok(());
        };
        assert_eq!(rows[0].id, id);
        assert_eq!(step.action(), Some(next.step));
        let is_so = match &rows[0].body {
            Body::Files(place) => {
                let target = &*place.files.first().context("no files")?.path;
                if busy.contains(target) {
                    return Ok(());
                }
                let is_here = |file: &Place| plan.editable.contains_key(&file.path);
                if !place.files.iter().all(is_here) {
                    return Ok(());
                }
                let runtime = plan.recipe.runtime;
                let found = repo.discover(Some(runtime))?;
                let pool = fresh(&repo.searchers(id)?, hunters);
                let lens = line::standing(&rows);
                let target = (target, lens.unwrap_or_default());
                let mut focused = repo.plan_for_report(found, runtime, target, &pool)?;
                let is_so = repo.rest_on(&mut focused, &rows)?;
                if is_so {
                    if lens.is_some() {
                        step = Step::start(!focused.guards.is_empty());
                    }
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
        assert!(self.row.is_some() || plan.basis.is_none());
        Ok(())
    }

    fn take_up(
        &mut self,
        repo: &Repo,
        plan: &mut Plan,
        id: u64,
        busy: &BTreeSet<String>,
        hunters: &[&str],
    ) -> Result<()> {
        let row = repo.row(id)?;
        let bug = row.bug()?;
        let runs = bugs::runs_on(&repo.store().open()?, id)?;
        let seen = self.seen(repo, bug, &runs)?;
        let found = seen.as_ref().map(|(target, _)| target);
        if [bug.target.as_ref(), found]
            .into_iter()
            .flatten()
            .any(|path| busy.contains(path))
        {
            return Ok(());
        }
        let is_other = bug.runtime.is_some_and(|own| own != plan.recipe.runtime);
        match seen {
            _ if is_other => {}
            Some(seen) => self.prove(repo, plan, (&row, &runs), seen)?,
            None => return self.search(repo, plan, (&row, &runs), busy, hunters),
        }
        assert!(self.bug.is_none_or(|bug| bug == id));
        if self.bug.is_none() {
            repo.change(|db| bugs::withdraw(db, id, Outcome::Stale))?;
        }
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
        (target, claim): (String, Claim),
    ) -> Result<()> {
        let bug = row.bug()?;
        assert!(self.start.is_none());
        assert!(row.outcome.is_none());
        let runtime = plan.recipe.runtime;
        let existing = claim.existing.as_deref();
        let key = journal::claim_fingerprint(&target, &claim.probe, existing, &claim.title);
        if plan.blocked.contains_key(&key) || !plan.editable.contains_key(&target) {
            return Ok(());
        }
        let lens = runs.last().and_then(|run| run.lens);
        let found = repo.discover(Some(runtime))?;
        let mut focused = repo.plan_for_target(found, runtime, &target, lens, None)?;
        focused.take_back(bug.undo.clone());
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
        if named.is_some() && busy.contains(&target) {
            return Ok(());
        }
        let missed = runs.iter().filter(|run| run.verdict().is_some_and(is_miss));
        let missed = missed.flat_map(Trace::searchers).cloned().collect();
        let pool = fresh(&missed, hunters);
        let found = repo.discover(Some(runtime))?;
        *plan = repo.plan_for_report(found, runtime, (&target, Lens::Break), &pool)?;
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

impl Repo {
    pub fn first(&self, now: Inventory, hunters: &[&str]) -> Result<(Plan, Option<(Action, Row)>)> {
        assert!(!hunters.is_empty());
        let dir = tempfile::tempdir()?;
        let state_dir = dir.path().to_owned();
        if let Some(db) = self.store().saved()? {
            db.execute("VACUUM INTO ?1", [state_dir.join(database::FILE).to_str()])?;
        }
        for name in ["policy.json", "seed.json"] {
            let file = self.state_dir.join(name);
            if file.try_exists()? {
                fs::copy(file, state_dir.join(name))?;
            }
        }
        let repo = Self {
            root: self.root.clone(),
            state_dir,
            upstream: self.upstream.clone(),
        };
        repo.study(&now)?;
        let runtime = now.selection();
        let mut plan = repo.plan(now, runtime)?;
        let first =
            Selection::resolve(&repo, &repo.state()?, &mut plan, hunters, false, &mut None)?;
        let row = first.bug.or(first.row).map(|id| repo.row(id)).transpose()?;
        assert_eq!(row.is_some(), first.start.is_some());
        let step = |row: Row| Some((row.step().or(first.start)?.action()?, row));
        Ok((plan, row.and_then(step)))
    }
}
