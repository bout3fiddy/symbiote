use super::case::Case;
use super::*;
use crate::Shown;
use crate::bugs;
use crate::git::scratch;
use crate::line::{self, Body, Bug, Place, Row};
use crate::project::planning::{Planning, Request};
use std::collections::BTreeSet;
use std::fs;
use symbiote_core::Edit;
use symbiote_core::bug::is_miss;
use symbiote_core::line::{Rank, Waiting};

const PATCH_BYTES_MAX: usize = 32 * 1024;
const EDIT: &str = "SELECT proof -> '$.candidate.edit' FROM run
    WHERE id = ?1 AND proof -> '$.candidate.edit' IS NOT NULL";
const REFUSED: &str = "The earlier patch was refused by a later review or check.";

#[derive(Default)]
pub(super) struct Selection {
    pub(super) start: Option<Step>,
    pub(super) bug: Option<u64>,
    pub(super) row: Option<u64>,
    pub(super) search: Option<state::Search>,
    pub(super) pool: Option<u64>,
    pub(super) hunt: Option<u64>,
    pub(super) finder: Option<String>,
    pub(super) known: Option<Known>,
    pub(super) plan: Option<Plan>,
}

pub(super) struct Known {
    pub(super) case: Case,
    pub(super) approval: Option<Sheet>,
    pub(super) failure: Option<String>,
    pub(super) patch: Option<String>,
    pub(super) refused: Vec<Edit>,
}

impl Known {
    fn new(repo: &Repo, bug: &Bug, fingerprint: &str, rules: &str) -> Result<Option<Self>> {
        let db = repo.store().open()?;
        let (mut runs, mut finders) = bugs::related(&db, None, Some(fingerprint))?;
        runs.retain(|run| run.matches_rules(rules));
        runs.retain(|run| run.fingerprint.as_deref() == Some(fingerprint));
        if !runs.iter().any(Trace::is_reproduced) {
            return Ok(None);
        }
        finders.extend(bug.finder.clone());
        assert!(finders.iter().all(|model| !model.is_empty()));
        let mut case = Case::default();
        let (mut approval, mut failure) = (None, None);
        let (mut patch, mut refused) = (None, Vec::new());
        for run in &runs {
            let own = Case::saved(&db, run.run.id)?;
            let known = own.as_ref().map_or(0, |_| {
                run.stages
                    .iter()
                    .rposition(journal::Stage::is_done)
                    .filter(|&at| run.stages[at].is_refusal())
                    .unwrap_or(run.stages.len())
            });
            case = own.unwrap_or(case);
            let last = run.stages.last().and_then(|s| s.meter.summary.as_ref());
            let end = match run.outcome {
                Some(Outcome::Stale) if last.is_none() && run.run.proposal.is_some() => {
                    Some(list::STALE)
                }
                Some(Outcome::Rejected) if last.is_none() => Some(REFUSED),
                _ => None,
            };
            let end = run.refusal().map(String::as_str).or(end);
            for why in run.objections(known).map(String::as_str).chain(end) {
                case.remember(why, Shown::default());
            }
            let judged = run.approval();
            if let Some(meter) = judged.filter(|vote| !vote.is_approved_by(&finders)) {
                let proof = repo.evidence(run.run.id)?;
                failure = proof.as_ref().and_then(|seen| seen.failure.clone());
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
            if run.refusal().is_some() {
                patch = None;
                refused.extend(repo.read::<Edit>(EDIT, [run.run.id])?);
            }
        }
        assert!(
            patch
                .as_ref()
                .is_none_or(|diff| diff.len() <= PATCH_BYTES_MAX)
        );
        Ok(Some(Self {
            case,
            approval,
            failure,
            patch,
            refused,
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

fn leave_to(repo: &Repo, row: &Waiting, own: Runtime) -> Result<()> {
    let choices = repo.discover(None)?.choices;
    assert!(!choices.is_empty());
    let is_known = choices.iter().any(|choice| choice.runtime == own);
    repo.change(|db| match is_known {
        true => line::put_off(db, row),
        false => bugs::withdraw(db, row.id, Outcome::Stale),
    })
}

fn list_failure(repo: &Repo, plan: &Plan) -> Result<bool> {
    for [path, title] in repo.baseline(plan)?.into_iter().flatten() {
        if !plan.context.contains(&path) {
            continue;
        }
        let Ok(Some(focused)) = repo.for_test(plan, &path) else {
            continue;
        };
        let blob = format!("{}:{path}", plan.base.head);
        let probe = repo.bytes(&["cat-file", "blob", &blob], vec![], PROBE_BYTES_MAX);
        let probe = probe.ok().and_then(|bytes| String::from_utf8(bytes).ok());
        let Some(probe) = probe.filter(|probe| probe.contains(title.as_str())) else {
            continue;
        };
        let key = journal::claim_fingerprint(&focused.target, &probe, Some(&path), &title);
        let (runs, _) = bugs::related(&repo.store().open()?, None, Some(&key))?;
        let is_same = |run: &Trace| {
            repo.moved(run, &plan.base.head)
                .is_ok_and(|moved| moved.is_empty())
        };
        if focused.blocked.contains_key(&key) || runs.last().is_some_and(is_same) {
            continue;
        }
        assert_eq!(focused.base, plan.base);
        assert!(focused.kept_test.is_err());
        let bug = Bug {
            target: Some(focused.target.clone()),
            runtime: Some(focused.recipe.runtime),
            claim: Some(Claim {
                title: title.clone(),
                probe,
                existing: Some(path.clone()),
                ..Claim::default()
            }),
            ..Bug::default()
        };
        let (reply, _) = repo.change(|db| bugs::list(db, &focused, bug, None))?;
        if matches!(reply, Reply::Listed) {
            return Ok(true);
        }
    }
    Ok(false)
}

impl state::Search {
    fn new(
        repo: &Repo,
        row: &Row,
        place: &line::Files,
        next: &Waiting,
        plan: &Plan,
    ) -> Result<Self> {
        assert_eq!(row.id, next.id);
        assert_eq!(next.kind, Kind::Files);
        let version = |file: &Place| {
            let oid = plan.oid(&file.path).context("unknown file")?;
            Ok((file.path.clone(), oid.to_owned()))
        };
        let after = if next.automatic() {
            let sql = "SELECT json_quote(max(id)) FROM line";
            repo.read::<u64>(sql, [])?.pop()
        } else {
            None
        };
        assert!(after.is_none_or(|last| last >= next.id));
        Ok(Self::Files {
            after,
            rule: row.parent.context("files of no rule")?,
            harm: next.harm,
            files: place.files.iter().map(version).collect::<Result<_>>()?,
        })
    }
}

impl Grant {
    pub(super) fn select(&self, ground: &Planning<'_>, hunters: &[&str]) -> Result<Selection> {
        use symbiote_core::share::strongest;
        use symbiote_core::standing::{Seat, Standings, Truth};
        let top = strongest(hunters, self.tier);
        let mut rank = Standings::default();
        for (model, grade, cost, weight) in &ground.history()?.looks {
            let won = *grade >= Some(symbiote_core::Severity::High);
            rank.tried(Action::Hunt, model, Truth::Shown(won), won, *weight);
            rank.spent(Action::Hunt, model, *cost, *weight);
        }
        let model = rank
            .pick(Action::Hunt, Seat::Trial, &top, &[])
            .context("no hunter")?;
        assert!(top.contains(&model));
        assert!(ground.general()?.basis.is_none());
        Ok(Selection {
            search: Some(self.start.clone()),
            finder: Some(model.into()),
            ..Selection::default()
        })
    }
}

impl Selection {
    pub(super) fn resolve(
        repo: &Repo,
        ground: &Planning<'_>,
        hunters: &[&str],
        (rank, can_ask, can_hunt, which): (Rank, bool, bool, (bool, bool)),
        checks: Option<bool>,
        tried: &mut Option<Tried>,
        excluded: &BTreeSet<u64>,
    ) -> Result<Self> {
        let searches = &ground.history()?.searches;
        let more = if rank >= Rank::Own && can_hunt && !which.0 {
            hunters
        } else {
            &[]
        };
        let db = repo.moment(&ground.inventory.base.head)?;
        let now = now_ms()?;
        let line = Repo::queue(&db, (now, now), which, Some(searches), more, excluded)?;
        drop(db);
        let mut offered = line.offered;
        let is_quiet = rank == Rank::Quiet;
        assert!(!which.0 || !is_quiet);
        let is_idle = is_quiet && offered.iter().all(|row| row.step != Action::Prove);
        let is_idle = is_idle && line.seats.has(Action::Prove);
        if is_idle && list_failure(repo, ground.general()?)? {
            offered = repo.offered(now_ms()?)?;
        }
        offered.retain(|row| {
            checks.is_none_or(|checks| checks == row.step.is_check())
                && row.starts(rank, can_ask, can_hunt)
        });
        let is_asked = |row: &Waiting| row.rank < Rank::Own;
        let seen = offered.iter().map(|row| row.id).collect();
        let mut selected = Self::default();
        for mut next in offered {
            if selected.start.is_some() {
                break;
            }
            if next.is_spare {
                let Some(id) = repo.spare(next.id, ground.busy(false)?)? else {
                    continue;
                };
                next.id = id;
            }
            *tried = Some(Tried::Row(next));
            match next.step {
                Action::Prove => selected.take_up(repo, ground, &next, hunters)?,
                _ => selected.follow(repo, ground, (&next, is_asked(&next)), hunters)?,
            }
        }
        if selected.start.is_none() && is_quiet && can_hunt {
            let again = repo.look_once_more(&seen, hunters)?;
            if let Some(next) = again {
                *tried = Some(Tried::Row(next));
                selected.follow(repo, ground, (&next, false), hunters)?;
            }
        }
        tried.take_if(|_| selected.start.is_none());
        let is_placed = selected.bug.is_some() || selected.row.is_some();
        assert_eq!(selected.start.is_some(), is_placed);
        assert!(selected.start.is_some() || selected.known.is_none());
        assert_eq!(selected.start.is_some(), selected.plan.is_some());
        if let (Some(Step::Prove(claim)), Some(plan)) = (&selected.start, &mut selected.plan) {
            assert!(plan.editable.contains_key(&plan.target) || plan.update.is_some());
            plan.keep_to(claim);
        }
        Ok(selected)
    }

    fn follow(
        &mut self,
        repo: &Repo,
        ground: &Planning<'_>,
        (next, is_asked): (&Waiting, bool),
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
        let (mut plan, is_so);
        match &rows[0].body {
            Body::Bug(Bug {
                runtime: Some(own), ..
            }) if *own != ground.runtime => return leave_to(repo, next, *own),
            Body::Files(_) if repo.find_again(&rows[0])? => return Ok(()),
            Body::Files(place) => {
                let target = &*place.files.first().context("no files")?.path;
                let is_here = |file: &Place| ground.is_editable(&file.path);
                if ground.busy(is_asked)?.contains(target) || !place.files.iter().all(is_here) {
                    return Ok(());
                }
                let pool = fresh(&repo.searchers(id)?, hunters);
                let standing = line::standing(&rows);
                let lens = match standing {
                    Some(Lens::Guards) => Lens::Guards,
                    _ if rows.iter().any(|row| row.report().is_some()) => Lens::Break,
                    _ => ground.history()?.lens,
                };
                plan = ground.plan(Request {
                    target: Some(target),
                    lens,
                    model: None,
                    pool: &pool,
                })?;
                let hunter = plan.hunter_model.as_deref();
                assert!(hunter.is_none_or(|hunter| pool.contains(&hunter)));
                assert_eq!(hunter.is_some(), !pool.is_empty());
                is_so = repo.rest_on(&mut plan, &rows)?;
                if is_so && standing.is_some() {
                    step = Step::start(!plan.guards.is_empty());
                }
            }
            _ => {
                plan = ground.general()?.clone();
                is_so = repo.rest_on(&mut plan, &rows)?;
            }
        }
        if is_so {
            if let Body::Files(place) = &rows[0].body {
                self.search = Some(state::Search::new(repo, &rows[0], place, next, &plan)?);
                self.finder = plan.hunter_model.clone();
            }
            self.start = Some(step);
            self.row = Some(id);
            self.plan = Some(plan);
        } else {
            repo.leave_out(id)?;
        }
        assert_eq!(self.row.is_some(), self.plan.is_some());
        Ok(())
    }

    fn take_up(
        &mut self,
        repo: &Repo,
        ground: &Planning<'_>,
        next: &Waiting,
        hunters: &[&str],
    ) -> Result<()> {
        assert!(self.start.is_none());
        let id = next.id;
        let row = repo.row(id)?;
        let own = row.bug()?.runtime;
        if let Some(own) = own.filter(|own| *own != ground.runtime) {
            return leave_to(repo, next, own);
        }
        if let Some(update) = &row.bug()?.update {
            let paths = [&update.manifest, &update.lockfile];
            let held = repo.held_files((Action::Prove, false), &ground.inventory.base.head)?;
            if !paths.into_iter().any(|path| held.contains(path)) {
                let mut plan = ground.general()?.clone();
                plan.for_update(update);
                assert!(!held.contains(&plan.target));
                self.plan = Some(plan);
                self.bug = Some(id);
                self.start = row.bug()?.claim.clone().map(Step::Prove);
                ensure!(self.start.is_some(), "an update without a claim");
            }
            return Ok(());
        }
        let runs = bugs::runs_on(&repo.store().open()?, id)?;
        let seen = self.seen(repo, row.bug()?, &runs)?;
        let seen = seen.context("no claim")?;
        let (target, claim) = &seen;
        let existing = claim.existing.as_deref();
        let key = journal::claim_fingerprint(target, &claim.probe, existing, &claim.title);
        assert!(!key.is_empty());
        let blocker = ground
            .history()?
            .blocked
            .get(&key)
            .map(|run| repo.trace(*run));
        let blocker = blocker.transpose()?.flatten();
        if blocker.is_some_and(|run| !run.is_settled()) {
            return Ok(());
        }
        self.prove(repo, ground, (&row, &runs, &key), seen, hunters)?;
        assert!(self.bug.is_none_or(|bug| bug == id));
        assert_eq!(self.bug.is_some(), self.start.is_some());
        if self.bug.is_none() {
            repo.change(|db| bugs::withdraw(db, id, Outcome::Stale))?;
        }
        Ok(())
    }

    fn seen(&self, repo: &Repo, bug: &Bug, runs: &[Trace]) -> Result<Option<(String, Claim)>> {
        assert!(self.start.is_none());
        assert!(self.bug.is_none());
        let is_over = |end| is_miss(end) || end == Outcome::Disputed;
        let is_missed = |run: &&Trace| run.verdict().is_some_and(is_over);
        for run in runs.iter().rev().take_while(|run| !is_missed(run)) {
            if let Some(seen) = repo.evidence(run.run.id)? {
                return Ok(Some((run.run.target.clone(), seen.claim)));
            }
        }
        Ok(bug.target.clone().zip(bug.claim.clone()))
    }

    fn prove(
        &mut self,
        repo: &Repo,
        ground: &Planning<'_>,
        (row, runs, key): (&Row, &[Trace], &str),
        (target, claim): (String, Claim),
        hunters: &[&str],
    ) -> Result<()> {
        let bug = row.bug()?;
        assert!(self.start.is_none());
        assert!(row.outcome.is_none());
        if ground.history()?.blocked.contains_key(key) || !ground.is_editable(&target) {
            return Ok(());
        }
        let lens = runs.last().and_then(|run| run.lens);
        let finder = bug.finder.as_deref();
        let finder = finder.filter(|model| hunters.contains(model));
        let mut plan = ground.plan(Request {
            target: Some(&target),
            lens: lens.unwrap_or_default(),
            model: finder,
            pool: &[],
        })?;
        plan.take_back(bug.undo.clone());
        if runs
            .last()
            .is_some_and(|run| run.outcome == Some(Outcome::Stale))
            && repo.rule_for(&plan, row.id, false)?.is_none()
        {
            return Ok(());
        }
        repo.rest_on(&mut plan, &repo.above(row.id)?)?;
        assert_eq!(plan.target, target);
        self.known = Known::new(repo, bug, key, &plan.file_rules)?;
        self.hunt = bug.hunt;
        self.finder.clone_from(&bug.finder);
        self.bug = Some(row.id);
        self.start = Some(Step::Prove(claim));
        self.plan = Some(plan);
        Ok(())
    }
}

impl Repo {
    pub fn first(&self, now: Inventory, hunters: &[&str]) -> Result<(Plan, Option<(Action, Row)>)> {
        assert!(!hunters.is_empty());
        let dir = scratch()?;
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
        let mut repo = self.clone();
        repo.state_dir = state_dir;
        repo.study(&now)?;
        let runtime = now.selection();
        let ground = Planning::new(&repo, now, runtime, true)?;
        let mut first = Selection::resolve(
            &repo,
            &ground,
            hunters,
            (Rank::Quiet, true, true, (false, true)),
            None,
            &mut None,
            &BTreeSet::new(),
        )?;
        let row = first.bug.or(first.row).map(|id| repo.row(id)).transpose()?;
        assert_eq!(row.is_some(), first.start.is_some());
        let plan = first.plan.take();
        let plan = plan.map_or_else(|| ground.general().cloned(), Ok)?;
        let step = |row: Row| Some((row.step().or(first.start)?.action()?, row));
        Ok((plan, row.and_then(step)))
    }
}
