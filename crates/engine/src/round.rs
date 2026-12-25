mod attempts;
pub(crate) mod next;
mod selection;

use super::*;
use attempts::Attempts;
use database::Saving;
use line::{Body, Bug, Draft, Progress, Row, SYMBIOTE};
use next::Next;
pub use next::{Unfinished, Working};
use selection::{Known, Selection};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use symbiote_core::line::{Kind, Waiting, has_seat};
use symbiote_core::schedule::{CutOff, WORKERS_MAX};
use symbiote_core::{Claim, Lens, Proof, Slice, Verdict};

const HELD_MAX: usize = 2 * WORKERS_MAX;
const MISSES_MAX: usize = 3;

pub type Held = BTreeMap<u64, Option<Box<Round>>>;

pub struct Task {
    pub run: u64,
    turn: Turn,
}

enum Turn {
    Step(Box<Round>),
    Ended(Box<Record>),
}

enum Tried {
    Row(Waiting),
    Run(u64),
}

pub struct Round {
    state: State,
    ticket: Ticket,
    plan: Plan,
    snapshot: Snapshot,
    next: Next,
    row: Option<Row>,
}

impl Turn {
    fn run(&self) -> u64 {
        let run = match self {
            Self::Step(round) => round.ticket.id,
            Self::Ended(run) => run.ticket.id,
        };
        assert!(run > 0);
        run
    }
}

impl Controller<'_> {
    pub fn pick(&mut self, held: &mut Held, hunters: &[&str]) -> Result<Option<Task>> {
        let kept = held.iter().filter(|(_, round)| round.is_some());
        let kept: Vec<u64> = kept.map(|(run, _)| *run).collect();
        for run in kept.iter().rev().skip(HELD_MAX) {
            held.remove(run);
        }
        let Some(turn) = self.turn(held, hunters)? else {
            return Ok(None);
        };
        let run = turn.run();
        assert!(run > 0);
        let before = held.insert(run, None);
        assert!(before.is_none(), "run {run} is handed out twice");
        Ok(Some(Task { run, turn }))
    }

    fn turn(&mut self, held: &mut Held, hunters: &[&str]) -> Result<Option<Turn>> {
        assert!(held.keys().all(|run| *run > 0));
        for _ in 0..MISSES_MAX {
            let mut tried = None;
            let error = match self.choose(held, hunters, &mut tried) {
                Err(error) => error,
                chosen => return chosen,
            };
            let _lock = self.repo.transaction(true)?;
            match tried {
                None => return Err(error),
                Some(Tried::Row(row)) => {
                    eprintln!("Row {} can't be taken: {error:#}", row.id);
                    self.repo.change(|db| line::missed(db, &row))?;
                }
                Some(Tried::Run(id)) => {
                    eprintln!("Run {id} can't go on: {error:#}");
                    let (mut state, by) = (self.repo.state()?, CutOff::Failed(now_ms()?));
                    assert!(id > 0);
                    self.repo.change(|db| state.leave(db, id, by))?;
                }
            }
        }
        anyhow::bail!("{MISSES_MAX} rows in a row can't be taken")
    }

    fn choose(
        &mut self,
        held: &mut Held,
        hunters: &[&str],
        tried: &mut Option<Tried>,
    ) -> Result<Option<Turn>> {
        let _lock = self.repo.transaction(true)?;
        let mut state = self.repo.state()?;
        if (self.options.stop)() || self.repo.is_paused()? {
            return Ok(None);
        }
        let is_out = |run: &u64| held.get(run).is_some_and(Option::is_none);
        let due = self.repo.due(&is_out)?;
        if due.is_none_or(|(_, is_told)| !is_told)
            && let Some(round) = self.start(self.repo.state()?, hunters, true, tried)?
        {
            return Box::new(round).begin(self).map(Some);
        }
        let Some((id, _)) = due else {
            let round = self.simulate(self.repo.state()?).unwrap_or_else(|error| {
                eprintln!("Left the simulator out: {error:#}");
                None
            });
            let round = match round {
                None => self.start(state, hunters, false, tried)?,
                round => round,
            };
            return round.map(|round| Box::new(round).begin(self)).transpose();
        };
        *tried = Some(Tried::Run(id));
        let (next, row) = self.repo.begun(id)?;
        let known = held.remove(&id).flatten();
        assert!(known.iter().all(|round| round.ticket.id == id));
        if let Some(mut round) = known.filter(|round| json!(round.next) == next) {
            (round.state, round.row) = (state, row);
            return round.begin(self).map(Some);
        }
        let run = self.repo.trace(id)?.context("missing trace")?;
        assert!(!run.is_pending());
        assert_eq!(run.run.id, id);
        let (plan, snapshot, next) = match self.again(&run, next) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                eprintln!("Run {id} can't go on: {error:#}");
                let ended = |db: &Saving<'_>| {
                    line::untried(db, &run.run)?;
                    state.finish(db, run.run, Outcome::Interrupted)
                };
                let ended = self.repo.change(ended)?;
                return Ok(Some(Turn::Ended(Box::new(ended))));
            }
        };
        let round = Round {
            state,
            ticket: run.run,
            plan,
            snapshot,
            next,
            row,
        };
        Box::new(round).begin(self).map(Some)
    }

    pub fn work(
        &mut self,
        task: Task,
        workers: &mut impl Workers,
    ) -> Result<ControlFlow<Record, Box<Round>>> {
        let id = task.run;
        assert!(id > 0);
        let done = match task.turn {
            Turn::Step(round) => round.run(self, workers)?,
            done => done,
        };
        assert_eq!(done.run(), id);
        Ok(match done {
            Turn::Step(round) => ControlFlow::Continue(round),
            Turn::Ended(run) => ControlFlow::Break(*run),
        })
    }

    fn again(&self, run: &Trace, next: Value) -> Result<(Plan, Snapshot, Next)> {
        assert!(run.outcome.is_none());
        let mut next: Next = serde_json::from_value(next).context("saved by another version")?;
        let is_lost = next.step == Step::Hunt && run.has_listed();
        ensure!(!is_lost, "the conversation of this hunt is gone");
        let (plan, snapshot) = self.rebuild(run, next.step.claim(), next.hunter.as_deref())?;
        if let Step::Verify(fix) | Step::Review(fix) | Step::Publish(fix) = &next.step
            && let Err(why) = snapshot.kept_test(&plan, &fix.edit)
        {
            next.attempts.untested(fix, &why);
            next.step = Step::Repair(fix.proof.clone());
        }
        Ok((plan, snapshot, next))
    }

    fn rebuild(
        &self,
        run: &Trace,
        claim: Option<&Claim>,
        hunter: Option<&str>,
    ) -> Result<(Plan, Snapshot)> {
        let found = self.repo.discover_base(run.run.base.clone(), run.runtime)?;
        let plan = self.repo.plan_for_run(found, run, claim, hunter)?;
        assert_eq!(plan.base, run.run.base);
        assert!(hunter.is_none() || plan.hunter_model.as_deref() == hunter);
        let snapshot = self.repo.snapshot(&plan)?;
        Ok((plan, snapshot))
    }

    fn is_full(&self) -> Result<bool> {
        Ok(self.repo.open_runs()? >= state::HISTORY_MAX)
    }

    fn simulate(&mut self, state: State) -> Result<Option<Round>> {
        let is_open = has_seat(Action::Simulate, &self.repo.steps()?);
        if !is_open || self.is_full()? {
            return Ok(None);
        }
        let Some((runtime, slice)) = self.repo.slice()? else {
            return Ok(None);
        };
        let plan = self.repo.discover(Some(runtime))?;
        let plan = self.repo.plan(plan, runtime)?;
        assert_eq!(plan.recipe.runtime, runtime);
        assert!(plan.undo.is_none());
        let step = Step::Simulate(slice);
        self.open(state, plan, step, Selection::default()).map(Some)
    }

    fn start(
        &mut self,
        mut state: State,
        hunters: &[&str],
        is_told: bool,
        tried: &mut Option<Tried>,
    ) -> Result<Option<Round>> {
        if self.is_full()? {
            return Ok(None);
        }
        let (day, limit) = (self.options.day, self.options.hunts_per_day);
        let can_hunt = state.budget.used(day) < limit;
        let is_open = !is_told && has_seat(Action::Hunt, &self.repo.steps()?);
        let mut offered = self.repo.offered(now_ms()?)?.into_iter();
        let is_new = offered.any(|row| row.starts(is_told, can_hunt));
        let is_idle = is_open && self.repo.is_quiet(now_ms()?, &BTreeSet::new(), can_hunt)?;
        if !is_new && !is_idle {
            return Ok(None);
        }
        let inventory = self.inventory()?;
        self.repo.study(&inventory)?;
        let (base, runtime) = (inventory.base.clone(), inventory.selection());
        let mut plan = self.repo.plan(inventory, runtime)?;
        let may = (is_told, can_hunt);
        let mut selection = Selection::resolve(self.repo, &state, &mut plan, hunters, may, tried)?;
        let Some(step) = selection.start.take() else {
            return Ok(None);
        };
        ensure!(base == plan.base, "base changed during selection");
        assert_eq!(plan.recipe.runtime, runtime);
        if !is_told && matches!(step, Step::Baseline | Step::Hunt) {
            let reserved = state.budget.reserve(day, limit);
            ensure!(reserved.is_ok(), "system day precedes the last hunt");
            assert!((1..=limit).contains(&state.budget.rounds));
        }
        self.open(state, plan, step, selection).map(Some)
    }

    fn open(
        &mut self,
        state: State,
        plan: Plan,
        step: Step,
        selection: Selection,
    ) -> Result<Round> {
        assert!(step.action().is_some());
        assert!(selection.start.is_none());
        let ticket = Ticket {
            id: self.repo.last_run()? + 1,
            base: plan.base.clone(),
            target: plan.target.clone(),
            proposal: None,
            undo: plan.undo.clone(),
            bug: selection.bug,
            row: selection.row,
        };
        assert!(ticket.id > 0);
        let mut round = Round {
            state,
            ticket,
            snapshot: self.repo.snapshot(&plan)?,
            next: Next::first(&plan, step),
            row: None,
            plan,
        };
        round.reserve(self, selection)?;
        assert_eq!(round.ticket.base, round.plan.base);
        Ok(round)
    }

    fn inventory(&self) -> Result<Inventory> {
        let inventory = self.repo.discover(self.options.runtime)?;
        assert!(!inventory.choices.is_empty());
        if let Some(policy) = self.repo.delivery_policy()? {
            ensure!(
                !inventory.guidance.proposals_only
                    && inventory.base.branch == policy.branch
                    && self.repo.clean()?,
                "GitHub preflight changed"
            );
        }
        Ok(inventory)
    }
}

impl Round {
    fn reserve(&mut self, controller: &mut Controller<'_>, selection: Selection) -> Result<()> {
        let is_code = self.plan.editable.contains_key(&self.plan.target);
        assert!(is_code || selection.row.is_some());
        if let Some(known) = selection.known {
            self.next.attempts.resume(known);
        }
        let mut run = Trace::new(&self.ticket)?;
        run.planned(&self.plan);
        let claim = self.next.step.claim();
        claim.into_iter().for_each(|claim| run.claimed(claim));
        assert!(!run.is_pending());
        controller.repo.change(|db| {
            journal::save(db, &run)?;
            if let Some(row) = selection.row {
                let row = line::take(db, row, run.run.id, now_ms()?)?;
                line::look_at(db, row, &self.plan)?;
            }
            self.take(db)?;
            self.next.save(db, self.ticket.id)?;
            self.evidence(db, &self.next.step)?;
            self.state.save(db)
        })?;
        (controller.emit)(Event::Reserved {
            id: self.ticket.id,
            path: self.plan.target.clone(),
        });
        Ok(())
    }

    fn take(&self, db: &Saving<'_>) -> Result<()> {
        assert!(self.ticket.id > 0);
        if let Some(bug) = self.ticket.bug {
            let row = line::take(db, bug, self.ticket.id, now_ms()?)?;
            assert_eq!(row.bug()?.undo, self.ticket.undo);
        }
        Ok(())
    }

    fn claim(&mut self, db: &Saving<'_>) -> Result<()> {
        let waiting = self.row.as_mut();
        if let Some(row) = waiting.filter(|row| row.state == Progress::Waiting) {
            assert_eq!(row.run, Some(self.ticket.id));
            *row = line::take(db, row.id, self.ticket.id, now_ms()?)?;
        }
        assert!(self.row.iter().all(|row| row.state == Progress::Taken));
        Ok(())
    }

    fn begin(mut self: Box<Self>, controller: &mut Controller<'_>) -> Result<Turn> {
        let id = self.ticket.id;
        let Some(action) = self.next.step.action() else {
            return self.finish(controller);
        };
        assert!(id > 0);
        controller.repo.change(|db| {
            self.claim(db)?;
            self.drop_fix(db, Outcome::Stale)?;
            journal::update(db, id, |trace| trace.begin(action, None))
        })?;
        (controller.emit)(Event::Dispatch { id, action });
        Ok(Turn::Step(self))
    }

    fn run(
        mut self: Box<Self>,
        controller: &mut Controller<'_>,
        workers: &mut impl Workers,
    ) -> Result<Turn> {
        let repo = controller.repo;
        let run = repo.trace(self.ticket.id)?.context("missing trace")?;
        assert!(run.is_pending());
        let (step, finders) = (self.next.step.clone(), repo.finders(&run)?);
        assert!(!matches!(step, Step::Stop(_)));
        let attempts = &mut self.next.attempts;
        let mut sheet = attempts.sheet(&step, &self.state, &self.plan, finders);
        sheet.fast = controller.repo.automatic()?;
        let begun = run.latest();
        sheet.origin = repo.origin(run.run.id, begun);
        let (kind, above) = match &step {
            Step::Review(_) => (Kind::Approval, self.row.as_ref().map(|row| row.id)),
            _ => (Kind::Fix, self.ticket.bug),
        };
        let given = repo.given(kind, above)?;
        let takes = |step: &Step| matches!(step, Step::Repair(_) | Step::Review(_));
        let result = match (&step, &given) {
            (step, Some(row)) if takes(step) => self.snapshot.hand_in(&self.plan, row, &mut sheet),
            (Step::Publish(candidate), _) => self.publish(repo, candidate),
            (Step::Simulate(slice), _) => self.simulate(repo, workers, (&step, slice), &mut sheet),
            (Step::Judge(proof), None) if self.next.attempts.failures.is_empty() => {
                self.judge(repo, workers, &step, proof, &mut sheet)
            }
            _ => workers.execute(&step, &self.plan, &self.snapshot, &mut sheet),
        };
        let _lock = repo.transaction(true)?;
        self.state = repo.state()?;
        let ours = repo.trace(self.ticket.id)?.context("missing trace")?;
        let is_ours = ours.is_pending() && ours.latest() == begun;
        ensure!(is_ours, "worker ticket changed");
        let given = given.filter(|_| takes(&step));
        match result {
            Ok(reply) => self.record(repo, reply, sheet, given)?,
            Err(error) => {
                let run = self.leave(controller, &error, sheet)?;
                return Ok(Turn::Ended(Box::new(run)));
            }
        }
        match self.next.step {
            Step::Stop(_) => self.finish(controller),
            _ => Ok(Turn::Step(self)),
        }
    }

    fn simulate(
        &self,
        repo: &Repo,
        workers: &mut impl Workers,
        (step, slice): (&Step, &Slice),
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        assert!(slice.count > 0);
        assert!(self.ticket.row.is_none() && self.ticket.bug.is_none());
        if let Some(sha) = &slice.undone
            && !repo.can_undo(&self.plan, self.snapshot.path(), sha)?
        {
            return Ok(Reply::Simulate(Verdict::Skipped));
        }
        workers.execute(step, &self.plan, &self.snapshot, sheet)
    }

    fn judge(
        &mut self,
        repo: &Repo,
        workers: &mut impl Workers,
        step: &Step,
        proof: &Proof,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        assert!(sheet.origin.is_some());
        let spare = repo.snapshot(&self.plan)?;
        let repair = Step::Repair(proof.clone());
        let (attempts, finders) = (&mut self.next.attempts, sheet.exclude_models.clone());
        let mut spent = attempts.sheet(&repair, &self.state, &self.plan, finders);
        spent.fast = sheet.fast;
        spent.origin.clone_from(&sheet.origin);
        assert!(spent.correction.is_none());
        let (result, ahead) = workers.execute_both(
            &self.plan,
            (step, &self.snapshot, sheet),
            (&repair, &spare, &mut spent),
        );
        assert!(sheet.ahead.is_none());
        match ahead {
            Some(Ok(reply)) if matches!(result, Ok(Reply::Judge(true))) => {
                sheet.ahead = Some(Box::new((reply, spent)));
            }
            _ => sheet.discard(spent),
        }
        assert!(sheet.ahead.is_none() || result.is_ok());
        result
    }

    fn publish(&self, repo: &Repo, candidate: &Candidate) -> Result<Reply> {
        assert!(self.ticket.proposal.is_none());
        let changes = self.snapshot.patched(&self.plan, &candidate.edit);
        let changes = changes.context("edit no longer matches")?;
        assert!(!changes.is_empty());
        assert!(changes.len() <= self.plan.files_max());
        let (id, run) = (self.ticket.id, repo.trace(self.ticket.id)?);
        let made_ms = run.context("missing trace")?.started_ms;
        let (branch, commit) = repo.publish(&self.plan.base, changes, id, made_ms)?;
        Ok(Reply::Publish { branch, commit })
    }

    fn record(
        &mut self,
        repo: &Repo,
        mut reply: Reply,
        mut sheet: Sheet,
        given: Option<Row>,
    ) -> Result<()> {
        assert!(self.ticket.proposal.is_none());
        if let (Step::Simulate(slice), Reply::Simulate(verdict)) = (&self.next.step, &reply) {
            repo.sliced(&self.plan, slice, verdict)?;
        }
        let is_moved = self.refocus(repo, &reply, &mut sheet)?;
        if let Some(row) = self.ticket.row {
            repo.recheck((&self.plan, row), &mut reply, &mut sheet)?;
        }
        repo.change(|db| {
            if let Some(row) = given {
                let is_fit = !matches!(reply, Reply::Repair(None));
                let fix = line::hand_over(db, &row, self.ticket.id, is_fit)?;
                self.row = fix.or(self.row.take());
            }
            let mut result = Some((reply, sheet));
            while let Some((reply, sheet)) = result {
                result = self.result(db, reply, sheet, is_moved)?;
            }
            self.state.save(db)
        })
    }

    fn result(
        &mut self,
        db: &Saving<'_>,
        mut reply: Reply,
        mut sheet: Sheet,
        is_moved: bool,
    ) -> Result<Option<(Reply, Sheet)>> {
        self.claim(db)?;
        let step = self.next.step.clone();
        assert!(!is_moved || step == Step::Hunt);
        let refused = match step {
            Step::Review(_) => Outcome::Rejected,
            _ => Outcome::Regression,
        };
        let changed = self.changed(&step, &mut reply, &mut sheet);
        let ahead = sheet.ahead.take().map(|done| *done);
        assert!(ahead.is_none() || step.claim().is_some());
        if let Some((failures, unparsed)) = sheet.baseline_observed.take() {
            let key = self.plan.key();
            self.state.record_baseline(key, failures, unparsed);
        }
        let attempts = &mut self.next.attempts;
        attempts.observe(&step, &mut reply, &mut sheet, &self.plan);
        self.adopt(db, &mut reply, &mut sheet)?;
        let revise = self.next.attempts.retry(&step, &reply, &sheet);
        assert!(revise.is_none() || ahead.is_none());
        let is_partial = sheet.meter.differential_pass || sheet.fast;
        self.note(db, (&step, &reply), sheet, changed, is_moved)?;
        self.next.step = match (revise, &reply) {
            (Some(next), _) if !self.is_overspent(db, &next)? => next,
            (_, Reply::Hunt(None) | Reply::Listed | Reply::KnownFinding) if step == Step::Hunt => {
                self.hunt_on(db, &reply)?
            }
            _ => self.advance(db, step, reply, is_partial)?,
        };
        self.hand_on(db, refused)?;
        if !matches!(self.next.step, Step::Judge(_)) {
            return Ok(ahead);
        }
        assert!(ahead.is_none());
        let approval = self.next.attempts.approval.take();
        Ok(approval.map(|sheet| (Reply::Judge(true), sheet)))
    }

    fn drop_fix(&mut self, db: &Saving<'_>, end: Outcome) -> Result<()> {
        let kind = self.next.step.kind().unwrap_or(Kind::Fix);
        assert!(self.row.iter().all(|row| row.run == Some(self.ticket.id)));
        if let Some(fix) = self.row.take_if(|row| row.body.kind() > kind) {
            line::done(db, &fix, end)?;
            self.row = line::open(db, self.ticket.id)?;
        }
        assert!(self.row.iter().all(|row| row.body.kind() <= kind));
        Ok(())
    }

    fn hand_on(&mut self, db: &Saving<'_>, refused: Outcome) -> Result<()> {
        self.drop_fix(db, refused)?;
        let above = self.row.take();
        let kind = above.as_ref().map(|row| row.body.kind());
        let Some(kind) = self.next.step.kind().or(kind) else {
            return self.next.save(db, self.ticket.id);
        };
        let next = json!(self.next);
        let body = match kind {
            Kind::Proof => Body::Proof(next),
            _ => Body::Fix(next),
        };
        assert_eq!(body.kind(), kind);
        db.execute("DELETE FROM next WHERE run = ?1", [self.ticket.id])?;
        let id = match above {
            Some(mut row) if row.body.kind() == kind => {
                row.body = body;
                line::write(db, &row, Some(0))?;
                row.id
            }
            above => {
                let claim = self.next.step.claim().context("a step without a claim")?;
                line::add(
                    db,
                    &Draft {
                        parent: above.map(|row| row.id).or(self.ticket.bug),
                        words: claim.title.clone(),
                        body,
                        added_by: self.next.attempts.writer(kind),
                        run: Some(self.ticket.id),
                    },
                )?
            }
        };
        self.row = Some(line::row(db, id)?);
        assert!(self.row.iter().all(|row| row.run == Some(self.ticket.id)));
        assert!(self.row.iter().all(|row| row.state == Progress::Waiting));
        Ok(())
    }

    fn note(
        &mut self,
        db: &Saving<'_>,
        (step, reply): (&Step, &Reply),
        sheet: Sheet,
        changed: Option<Vec<String>>,
        is_moved: bool,
    ) -> Result<()> {
        assert!(self.ticket.proposal.is_none());
        if let (Step::Publish(fix), Reply::Publish { branch, commit }) = (step, reply) {
            self.ticket.proposal = Some(Proposal {
                title: fix.proof.claim.title.clone(),
                branch: branch.clone(),
                commit: commit.clone(),
            });
        }
        let is_published = matches!(step, Step::Publish(_));
        assert_eq!(self.ticket.proposal.is_some(), is_published);
        journal::update(db, self.ticket.id, |trace| {
            trace.run.clone_from(&self.ticket);
            if !trace.is_pending() {
                let action = step.action().context("terminal step")?;
                trace.begin(action, sheet.meter.started_ms)?;
            }
            trace.measured(sheet, Ok(reply))?;
            if is_moved {
                trace.planned(&self.plan);
            }
            if let Some(changed) = changed {
                trace.changed = changed;
            }
            if let Step::Publish(fix) = step {
                trace.seal = Some(acceptance::seal(&self.ticket, fix, trace)?);
            }
            Ok(())
        })
    }

    fn advance(
        &mut self,
        db: &Saving<'_>,
        step: Step,
        reply: Reply,
        is_partial: bool,
    ) -> Result<Step> {
        let key = self.plan.key();
        let is_green = matches!(reply, Reply::Verify { checks: true, .. });
        let is_clean = is_green && !is_partial && self.state.baseline != key;
        if is_clean {
            self.state.record_baseline(key, vec![], false);
        }
        assert!(!is_clean || self.state.baseline == self.plan.key());
        let next = step.advance(reply);
        let mut next = next.map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
        let is_ready = matches!(next, Step::Stop(Outcome::Ready));
        assert_eq!(is_ready, self.ticket.proposal.is_some());
        if let Step::Repair(proof) = &mut next {
            self.next.attempts.prepare_repair(proof);
        }
        self.evidence(db, &next)?;
        Ok(next)
    }

    fn hunt_on(&self, db: &Saving<'_>, reply: &Reply) -> Result<Step> {
        let run = journal::trace(db, self.ticket.id)?.context("missing trace")?;
        assert!(run.outcome.is_none());
        let hunts = run.stages.iter().filter(|s| s.action == Action::Hunt);
        let is_open = self.next.attempts.thread.is_some();
        assert!(!is_open || self.ticket.row.is_some());
        let hunts = is_open.then(|| hunts.count());
        Ok(Step::hunt_on(reply, hunts, run.has_listed()))
    }

    fn adopt(&mut self, db: &Saving<'_>, reply: &mut Reply, sheet: &mut Sheet) -> Result<()> {
        if let Reply::Rows(entries) = &*reply {
            assert!(entries.is_empty() || sheet.meter.model.is_some());
            let model = sheet.meter.model.as_deref().unwrap_or(line::SYMBIOTE);
            return line::write_down(db, (&self.ticket, &self.plan), entries, model);
        }
        if let Some(files) = sheet.read.take() {
            line::note_read(db, &self.ticket, files)?;
        }
        let (None, Reply::Hunt(Some(claim)) | Reply::Recurrence(claim)) =
            (self.ticket.bug, &*reply)
        else {
            return Ok(());
        };
        assert!(self.ticket.proposal.is_none());
        let target = sheet.target.take();
        let bug = Bug {
            target: target.or_else(|| Some(self.plan.target.clone())),
            runtime: Some(self.plan.recipe.runtime),
            claim: Some(claim.clone()),
            finder: sheet.meter.model.clone(),
            hunt: self.ticket.row.map(|_| self.ticket.id),
            undo: None,
        };
        let parent = self.ticket.row.filter(|_| !sheet.is_other);
        let is_listed = self.next.attempts.thread.is_some();
        assert!(!is_listed || bug.hunt.is_some());
        let found = match is_listed {
            true => bugs::list(db, bug, parent)?,
            false => bugs::adopt(db, &self.plan, bug, parent)?,
        };
        self.ticket.bug = found.filter(|_| !is_listed);
        if self.ticket.bug.is_some() && parent != self.ticket.row {
            line::passed_by(db, &self.ticket)?;
        }
        self.take(db)?;
        if is_listed || found.is_none() {
            sheet.meter.summary = Some(claim.title.clone());
            *reply = Reply::Listed;
        }
        if found.is_none() {
            sheet.meter.reason = Some("open_bug".into());
            *reply = Reply::KnownFinding;
        }
        Ok(())
    }

    fn is_overspent(&self, db: &Saving<'_>, next: &Step) -> Result<bool> {
        use symbiote_core::bug::{NANO_USD_MAX, nano_usd};
        if !matches!(next, Step::Repair(_)) {
            return Ok(false);
        }
        let bug = self.ticket.bug.context("repair without a bug")?;
        let runs = bugs::tried(db, bug)?;
        assert!(runs.last().is_some_and(|run| run.outcome.is_none()));
        assert!(runs.iter().rev().skip(1).all(|run| run.outcome.is_some()));
        Ok(nano_usd(&runs) >= NANO_USD_MAX)
    }

    fn refocus(&mut self, repo: &Repo, reply: &Reply, sheet: &mut Sheet) -> Result<bool> {
        if sheet.thread.is_some() {
            return Ok(false);
        }
        let found = sheet.target.take().filter(|_| self.ticket.bug.is_none());
        if sheet.is_other && self.ticket.bug.is_none() {
            self.plan.basis = None;
        }
        let is_found = matches!(reply, Reply::Hunt(Some(_)));
        let Some(path) = found.filter(|path| is_found && *path != self.plan.target) else {
            return Ok(false);
        };
        let runtime = self.plan.recipe.runtime;
        let found = repo.discover_base(self.plan.base.clone(), Some(runtime))?;
        let (lens, hunter) = (Some(self.plan.lens), self.plan.hunter_model.as_deref());
        let mut plan = repo.plan_for_target(found, runtime, &path, lens, hunter)?;
        let row = self.ticket.row.filter(|_| self.plan.basis.is_some());
        let rows = row.map(|row| repo.above(row)).transpose()?;
        repo.rest_on(&mut plan, &rows.unwrap_or_default())?;
        ensure!(plan.base == self.ticket.base, "base changed during refocus");
        assert_eq!(plan.target, path);
        assert_eq!(plan.recipe.runtime, self.plan.recipe.runtime);
        self.plan = plan;
        self.snapshot = repo.snapshot(&self.plan)?;
        self.ticket.target.clone_from(&self.plan.target);
        Ok(true)
    }

    fn evidence(&self, db: &Saving<'_>, step: &Step) -> Result<()> {
        let run = &self.ticket;
        let proof = match step {
            Step::Prove(claim) => json!({"run": run, "claim": claim}),
            Step::Judge(proof) | Step::Repair(proof) => json!({"run": run, "proof": proof}),
            Step::Verify(candidate) => json!({"run": run, "candidate": candidate}),
            _ => return Ok(()),
        };
        assert!(run.proposal.is_none());
        assert_eq!(run.target, self.plan.target);
        journal::prove(db, run.id, &proof)
    }

    fn leave(
        mut self: Box<Self>,
        controller: &mut Controller<'_>,
        error: &anyhow::Error,
        sheet: Sheet,
    ) -> Result<Record> {
        assert!(self.ticket.proposal.is_none());
        let (id, ticket) = (self.ticket.id, self.ticket);
        let by = BudgetStop::cut_off(error, &sheet.meter)?;
        let run = controller.repo.change(|db| {
            journal::update(db, id, |trace| trace.measured(sheet, Err(error)))?;
            if ticket.bug.is_some() {
                return self.state.leave(db, id, by);
            }
            if matches!(by, CutOff::Paused(_)) {
                line::untried(db, &ticket)?;
            }
            self.state.finish(db, ticket, Outcome::Interrupted)
        })?;
        assert_eq!(run.outcome, Outcome::Interrupted);
        (controller.emit)(Event::Finished {
            run: Box::new(run.clone()),
        });
        Ok(run)
    }

    fn finish(mut self: Box<Self>, controller: &mut Controller<'_>) -> Result<Turn> {
        let (repo, id) = (controller.repo, self.ticket.id);
        let Step::Stop(outcome) = self.next.step else {
            anyhow::bail!("run {id} has another step to go")
        };
        assert_eq!(outcome == Outcome::Ready, self.ticket.proposal.is_some());
        let run = repo.trace(id)?.context("missing trace")?;
        let (is_ready, policy) = (outcome == Outcome::Ready, repo.delivery_policy()?);
        let is_approved = is_ready && (policy.is_none() || run.clean_suite());
        let run = repo.change(|db| {
            if is_approved {
                repo.approve(db, &self.ticket, policy)?;
            }
            self.state.finish(db, self.ticket, outcome)
        })?;
        (controller.emit)(Event::Finished {
            run: Box::new(run.clone()),
        });
        Ok(Turn::Ended(Box::new(run)))
    }
}
