mod attempts;
pub(crate) mod next;
mod selection;

use super::*;
use acceptance::Delivery;
use attempts::Attempts;
pub(crate) use attempts::clipped;
use database::Saving;
use next::Next;
pub use next::Unfinished;
use selection::{Known, Selection};
use serde_json::{Value, json};
use state::Intent;
use std::fs::File;
use symbiote_core::{Claim, Lens, Proof};

struct Round {
    lock: Option<File>,
    state: State,
    ticket: Ticket,
    plan: Plan,
    snapshot: Snapshot,
    next: Next,
    hunted: Option<(String, Value)>,
}

impl Controller<'_> {
    pub fn round(&mut self, workers: &mut impl Workers) -> Result<Option<Record>> {
        let lock = self.repo.transaction(true)?;
        let mut state = self.repo.state()?;
        ensure!(
            self.repo.automatic()? == self.options.delivery.is_some(),
            "the delivery policy changed"
        );
        if state.queue.len() + state.jobs.len() >= state::HISTORY_MAX {
            return Ok(None);
        }
        let Some((id, next)) = self.repo.cut_off()? else {
            let round = self.start(lock, state, workers)?;
            return round.map(|round| round.run(self, workers)).transpose();
        };
        assert!(state.jobs.iter().all(|job| job.ticket.id != id));
        let run = self.repo.trace(id)?.context("missing trace")?;
        let (plan, snapshot, next) = match self.again(&run, next) {
            Ok(rebuilt) => rebuilt,
            Err(error) => {
                eprintln!("Run {id} can't go on: {error:#}");
                let ended = |db: &Saving<'_>| state.finish(db, run.run, Outcome::Interrupted);
                return self.repo.change(ended).map(Some);
            }
        };
        let mut round = Round {
            lock: Some(lock),
            state,
            ticket: run.run,
            plan,
            snapshot,
            next,
            hunted: None,
        };
        let job = round.job(Action::Plan);
        self.repo.change(|db| round.state.take(db, job))?;
        assert_eq!(round.ticket.id, id);
        round.run(self, workers).map(Some)
    }

    fn again(&self, run: &Trace, next: Value) -> Result<(Plan, Snapshot, Next)> {
        assert!(run.outcome.is_none());
        let next: Next = serde_json::from_value(next).context("saved by another version")?;
        let found = self.repo.discover_base(run.run.base.clone(), run.runtime)?;
        let (claim, hunter) = (next.step.claim(), next.hunter.as_deref());
        let mut plan = self.repo.plan_for_run(found, run, claim, hunter)?;
        if let Some((trial, turn)) = self.options.trial.zip(run.trial.clone()) {
            plan.knobs = trial.knobs(turn.side);
            plan.turn = Some(turn);
        }
        assert_eq!(plan.base, run.run.base);
        let snapshot = self.repo.snapshot(&plan)?;
        Ok((plan, snapshot, next))
    }

    fn start(
        &mut self,
        lock: File,
        mut state: State,
        workers: &mut impl Workers,
    ) -> Result<Option<Round>> {
        if !self.reserve(&mut state)? {
            return Ok(None);
        }
        let inventory = self.inventory()?;
        let ticket = Ticket {
            id: state.next_id()?,
            base: inventory.base.clone(),
            target: String::new(),
            proposal: None,
            undo: None,
            bug: None,
        };
        let runtime = match inventory.selection(&state) {
            Some(runtime) => runtime,
            None => self.choose(&mut state, &ticket, &inventory, workers)?,
        };
        let mut plan = self.repo.plan_with_hunters(
            inventory,
            runtime,
            &state.revision,
            state.cursor,
            workers.hunters(),
            now_ms()?,
        )?;
        let selection = Selection::resolve(self.repo, &state, &mut plan, workers.hunters().0)?;
        if let Some(trial) = self.options.trial {
            selection.join(trial, self.repo, &mut plan)?;
        }
        ensure!(ticket.base == plan.base, "base changed during selection");
        assert_eq!(plan.recipe.runtime, runtime);
        let is_busy = state.busy_files().any(|path| *path == plan.target);
        if selection.start.is_none() && is_busy {
            return Ok(None);
        }
        assert!(!is_busy || matches!(selection.start, Some(Step::Locate)));
        let mut round = Round {
            lock: Some(lock),
            state,
            ticket,
            snapshot: self.repo.snapshot(&plan)?,
            next: Next::first(&plan),
            plan,
            hunted: None,
        };
        round.reserve(self, selection)?;
        Ok(Some(round))
    }

    fn choose(
        &mut self,
        state: &mut State,
        ticket: &Ticket,
        inventory: &Inventory,
        workers: &mut impl Workers,
    ) -> Result<Runtime> {
        let (id, action) = (ticket.id, Action::Discover);
        assert!(inventory.choices.len() > 1);
        assert!(ticket.target.is_empty());
        let job = Intent {
            ticket: ticket.clone(),
            action,
            lens: None,
            model: None,
        };
        self.repo.change(|db| state.begin(db, job))?;
        (self.emit)(Event::Dispatch { id, action });
        let mut sheet = Sheet::default();
        let chosen = workers.choose(&inventory.choices, &mut sheet.meter);
        self.repo.change(|db| {
            let result = chosen.as_ref().map(|_| None);
            journal::update(db, ticket, |trace| trace.measured(sheet, result))?;
            if chosen.is_err() {
                state.drop_job(id)?;
                state.finish(db, ticket.clone(), Outcome::Interrupted)?;
            }
            Ok(())
        })?;
        chosen
    }

    fn reserve(&mut self, state: &mut State) -> Result<bool> {
        let day = self.options.day;
        match state.budget.reserve(day, self.options.rounds_per_day) {
            Ok(()) => {}
            Err(Limit::DailyRounds) => {
                (self.emit)(Event::Budget {
                    day,
                    rounds: state.budget.rounds,
                });
                return Ok(false);
            }
            Err(Limit::ClockMovedBack) => anyhow::bail!("system day precedes the last reservation"),
        }
        assert!(state.budget.rounds > 0);
        assert_eq!(day, state.budget.day);
        assert!(state.budget.rounds <= self.options.rounds_per_day);
        Ok(true)
    }

    fn inventory(&self) -> Result<Inventory> {
        let inventory = self.repo.discover(self.options.runtime)?;
        assert!(!inventory.choices.is_empty());
        if let Some(policy) = &self.options.delivery {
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
        assert!(self.plan.cursor < self.plan.targets);
        assert!(self.plan.editable.contains_key(&self.plan.target));
        assert!(self.lock.is_some());
        let is_known = selection.start.is_some();
        self.ticket.target.clone_from(&self.plan.target);
        self.ticket.undo.clone_from(&self.plan.undo);
        self.ticket.bug = selection.bug;
        self.next.attempts.finder = selection.finder;
        if let Some(known) = selection.known {
            self.next.attempts.resume(known);
        }
        if let Some(step) = selection.start {
            self.next.step = step;
        }
        self.state.reserve(&self.plan, &self.ticket, is_known);
        let job = self.job(Action::Plan);
        controller.repo.change(|db| {
            journal::update(db, &self.ticket, |trace| {
                trace.planned(&self.plan, is_known || self.plan.guards.is_empty());
                let claim = self.next.step.claim();
                claim.into_iter().for_each(|claim| trace.claimed(claim));
                Ok(())
            })?;
            self.next.save(db, self.ticket.id)?;
            self.evidence(db, &self.next.step)?;
            self.state.take(db, job)
        })?;
        (controller.emit)(Event::Reserved {
            id: self.ticket.id,
            path: self.plan.target.clone(),
        });
        Ok(())
    }

    fn job(&self, action: Action) -> Intent {
        assert_eq!(self.ticket.target, self.plan.target);
        assert_eq!(self.ticket.base, self.plan.base);
        Intent {
            ticket: self.ticket.clone(),
            action,
            lens: Some(self.plan.lens),
            model: self.plan.hunter_model.clone(),
        }
    }

    fn run(
        mut self,
        controller: &mut Controller<'_>,
        workers: &mut impl Workers,
    ) -> Result<Record> {
        let id = self.ticket.id;
        for _ in 0..journal::STAGES_MAX {
            assert!(self.lock.is_some());
            assert!(self.state.jobs.iter().any(|job| job.ticket.id == id));
            if let Step::Stop(outcome) = self.next.step {
                return self.finish(controller, workers, outcome);
            }
            if (controller.options.stop)() {
                let (ticket, outcome) = (self.ticket, Outcome::Interrupted);
                return Ok(Record { ticket, outcome });
            }
            let action = self.next.step.action().context("terminal step")?;
            (controller.emit)(Event::Dispatch { id, action });
            let (reply, sheet) = match self.next.early.take() {
                Some(known) => known,
                None => match self.dispatch(controller, workers, action)? {
                    (Ok(reply), sheet) => (reply, sheet),
                    (Err(error), sheet) => return self.leave(controller, &error, sheet),
                },
            };
            self.record(controller.repo, reply, sheet)?;
        }
        anyhow::bail!("round exceeded stage limit")
    }

    fn dispatch(
        &mut self,
        controller: &Controller<'_>,
        workers: &mut impl Workers,
        action: Action,
    ) -> Result<(Result<Reply>, Sheet)> {
        assert!(self.lock.is_some());
        assert!(self.next.early.is_none());
        let repo = controller.repo;
        let job = self.job(action);
        repo.change(|db| self.state.begin(db, job))?;
        let step = self.next.step.clone();
        let mut sheet = self.next.attempts.sheet(&step, &self.state, &self.plan);
        sheet.fast = controller.options.delivery.is_some();
        drop(self.lock.take());
        let result = match &step {
            Step::Publish(candidate) => self.publish(repo, candidate),
            Step::Judge(proof) if self.next.attempts.failures.is_empty() => {
                self.judge(repo, workers, &step, proof, &mut sheet)
            }
            _ => workers.execute(&step, &self.plan, &self.snapshot, &mut sheet),
        };
        self.lock = Some(repo.transaction(true)?);
        self.state = repo.state()?;
        let is_ours = |job: &Intent| {
            job.action == action
                && job.ticket.id == self.ticket.id
                && job.ticket.base == self.ticket.base
                && job.ticket.target == self.ticket.target
        };
        ensure!(self.state.jobs.iter().any(is_ours), "worker ticket changed");
        Ok((result, sheet))
    }

    fn judge(
        &mut self,
        repo: &Repo,
        workers: &mut impl Workers,
        step: &Step,
        proof: &Proof,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let spare = repo.snapshot(&self.plan)?;
        let repair = Step::Repair(proof.clone());
        let mut spent = self.next.attempts.sheet(&repair, &self.state, &self.plan);
        spent.fast = sheet.fast;
        assert!(spent.correction.is_none());
        let (result, early) = workers.execute_both(
            &self.plan,
            (step, &self.snapshot, sheet),
            (&repair, &spare, &mut spent),
        );
        match early {
            Some(Ok(reply)) if matches!(result, Ok(Reply::Judge(true))) => {
                self.next.early = Some((reply, spent));
            }
            _ => sheet.discard(spent),
        }
        assert!(self.next.early.is_none() || result.is_ok());
        result
    }

    fn publish(&self, repo: &Repo, candidate: &Candidate) -> Result<Reply> {
        assert!(self.ticket.proposal.is_none());
        let changes = self.snapshot.changes(&self.plan, candidate);
        let changes = changes.context("edit no longer matches")?;
        assert!(!changes.is_empty());
        assert!(changes.len() <= self.plan.max_files + usize::from(self.plan.retain_regression));
        let (id, run) = (self.ticket.id, repo.trace(self.ticket.id)?);
        let made_ms = run.context("missing trace")?.started_ms;
        let (branch, commit) = repo.publish(&self.plan.base, changes, id, made_ms)?;
        Ok(Reply::Publish { branch, commit })
    }

    fn record(&mut self, repo: &Repo, mut reply: Reply, mut sheet: Sheet) -> Result<()> {
        assert!(self.lock.is_some());
        let step = self.next.step.clone();
        let is_moved = self.refocus(repo, &mut reply, &mut sheet)?;
        let changed = self.changed(&step, &mut reply, &mut sheet);
        let verified = sheet.verified.take();
        if matches!(step, Step::Repair(_)) {
            self.next.reviewed = sheet.reviewed.take();
            assert!(self.next.reviewed.is_none() || verified.is_some());
        }
        if let Some((failures, unparsed)) = sheet.baseline_observed.take() {
            let key = self.plan.key();
            self.state.record_baseline(key, failures, unparsed);
        }
        let attempts = &mut self.next.attempts;
        attempts.observe(&step, &mut reply, &mut sheet, &self.plan);
        if matches!(step, Step::Hunt) {
            self.hunted.clone_from(&attempts.thread);
        }
        repo.change(|db| {
            self.adopt(db, &mut reply, &mut sheet)?;
            let revise = self.next.attempts.retry(&step, &reply, &sheet);
            let is_partial = sheet.meter.differential_pass || sheet.fast;
            self.note(db, (&step, &reply), sheet, changed, is_moved)?;
            self.next.step = match revise {
                Some(next) if !self.is_overspent(db, &next)? => next,
                _ => self.advance(db, step, reply, is_partial)?,
            };
            let known = match self.next.step {
                Step::Judge(_) => {
                    let approval = self.next.attempts.approval.take();
                    approval.map(|sheet| (Reply::Judge(true), sheet))
                }
                Step::Verify(_) => verified.map(|done| *done),
                Step::Review(_) => self.next.reviewed.take().map(|done| *done),
                _ => None,
            };
            assert!(known.is_none() || self.next.early.is_none());
            self.next.early = self.next.early.take().or(known);
            self.next.save(db, self.ticket.id)?;
            self.state.save(db)
        })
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
        journal::update(db, &self.ticket, |trace| {
            if !trace.is_pending() {
                trace.begin(step.action().context("terminal step")?)?;
            }
            trace.measured(sheet, Ok(Some(reply)))?;
            if is_moved {
                trace.planned(&self.plan, trace.cached);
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
        let is_clean = match &reply {
            Reply::Verify { checks: true, .. } => !is_partial && self.state.baseline != key,
            Reply::Baseline(true) => self.plan.guards.is_empty(),
            _ => false,
        };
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

    fn adopt(&mut self, db: &Saving<'_>, reply: &mut Reply, sheet: &mut Sheet) -> Result<()> {
        let (None, Reply::Hunt(Some(claim)) | Reply::Recurrence(claim)) =
            (self.ticket.bug, &*reply)
        else {
            return Ok(());
        };
        assert!(self.ticket.proposal.is_none());
        let finder = self.next.attempts.finder.clone();
        self.ticket.bug = bugs::adopt(db, &self.plan, claim, finder)?;
        if self.ticket.bug.is_none() {
            sheet.meter.reason = Some("open_bug".into());
            *reply = match reply {
                Reply::Hunt(_) => Reply::KnownFinding,
                _ => Reply::Baseline(false),
            };
        }
        assert!(self.ticket.bug.is_some() || sheet.meter.reason.is_some());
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

    fn refocus(&mut self, repo: &Repo, reply: &mut Reply, sheet: &mut Sheet) -> Result<bool> {
        let focused = match reply {
            Reply::Recurrence(Claim {
                existing: Some(path),
                ..
            }) => {
                let focused = repo.for_test(&self.plan, path)?;
                if focused.is_none() {
                    sheet.meter.reason = Some("unknown_test_owner".to_owned());
                    *reply = Reply::Baseline(false);
                }
                focused
            }
            Reply::Locate(Some(path)) => {
                let runtime = self.plan.recipe.runtime;
                let found = repo.discover_base(self.plan.base.clone(), Some(runtime))?;
                let (lens, hunter) = (Some(Lens::Break), self.plan.hunter_model.as_deref());
                let mut focused = repo.plan_for_target(found, runtime, path, lens, hunter)?;
                focused.report = self.plan.report.take();
                (focused.knobs, focused.turn) = (self.plan.knobs, self.plan.turn.take());
                Some(focused)
            }
            _ => None,
        };
        let Some(plan) = focused else {
            return Ok(false);
        };
        ensure!(plan.base == self.ticket.base, "base changed during refocus");
        assert_eq!(plan.recipe.runtime, self.plan.recipe.runtime);
        assert!(self.hunted.is_none());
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
        mut self,
        controller: &mut Controller<'_>,
        error: &anyhow::Error,
        sheet: Sheet,
    ) -> Result<Record> {
        assert!(self.lock.is_some());
        let (id, ticket) = (self.ticket.id, self.ticket);
        let run = controller.repo.change(|db| {
            journal::update(db, &ticket, |trace| trace.measured(sheet, Err(error)))?;
            if ticket.bug.is_some() {
                return self.state.leave(db, id);
            }
            self.state.drop_job(id)?;
            self.state.finish(db, ticket, Outcome::Interrupted)
        })?;
        assert_eq!(run.outcome, Outcome::Interrupted);
        (controller.emit)(Event::Finished { run: run.clone() });
        Ok(run)
    }

    fn follow_up(&mut self, repo: &Repo, outcome: Outcome) -> Option<(Sheet, Questions)> {
        use Outcome::{Duplicate, NoFinding, Refuted, Unproven};
        let thread = self.hunted.take()?;
        let finder = self.next.attempts.finder.as_ref();
        assert!(finder.is_none_or(|model| *model == thread.0));
        let more = !matches!(outcome, NoFinding | Duplicate | Refuted | Unproven);
        let (lens, target) = (self.plan.lens.other(), &self.plan.target);
        let base = &self.plan.base.head;
        let is_same = repo
            .git(&["diff", "--quiet", base, "HEAD", "--", target])
            .is_ok();
        let is_due = is_same && self.state.due(lens).contains(target);
        let other = is_due.then_some(lens);
        let sheet = Sheet {
            meter: Meter {
                model: Some(thread.0.clone()),
                ..Meter::default()
            },
            thread: Some(thread),
            ..Sheet::default()
        };
        assert!(sheet.meter.calls.is_empty());
        assert_ne!(other, Some(self.plan.lens));
        (more || is_due).then_some((sheet, Questions { more, other }))
    }

    fn finish(
        mut self,
        controller: &mut Controller<'_>,
        workers: &mut impl Workers,
        outcome: Outcome,
    ) -> Result<Record> {
        let (repo, id) = (controller.repo, self.ticket.id);
        assert!(self.lock.is_some());
        assert_eq!(outcome == Outcome::Ready, self.ticket.proposal.is_some());
        assert!(self.next.early.is_none());
        let follow_up = self.follow_up(repo, outcome);
        let run = repo.trace(id)?.context("missing trace")?;
        match &controller.options.delivery {
            _ if outcome != Outcome::Ready => {}
            None => self.state.waiting.offer(id),
            Some(policy) if run.clean_suite() => {
                let fix = Delivery::prepare(repo, &self.ticket, policy.clone())?;
                self.state.enqueue(fix);
            }
            Some(_) => {}
        }
        self.state.drop_job(id)?;
        if follow_up.is_some() {
            self.state.jobs.push(self.job(Action::Hunt));
        }
        let run = repo.change(|db| self.state.finish(db, self.ticket, outcome))?;
        (controller.emit)(Event::Finished { run: run.clone() });
        drop(self.lock);
        if let Some((mut sheet, asked)) = follow_up {
            workers.ask_on(&self.plan, &self.snapshot, &mut sheet, asked);
            repo.found_more(&run.ticket, &self.plan, sheet)?;
        }
        Ok(run)
    }
}

impl Repo {
    fn found_more(&self, run: &Ticket, plan: &Plan, mut sheet: Sheet) -> Result<()> {
        assert_eq!(run.target, plan.target);
        assert_eq!(run.base, plan.base);
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        let proof = self.inspect(run.id, true)?;
        let candidate = &proof["evidence"]["candidate"];
        self.change(|db| {
            for (target, claim) in sheet.leads.drain(..) {
                let lead = Bug {
                    target: Some(target),
                    runtime: Some(plan.recipe.runtime),
                    claim: Some(claim),
                    finder: sheet.meter.model.clone(),
                    ..Bug::default()
                };
                bugs::add(db, &lead)?;
            }
            if let Some(also) = &sheet.also {
                assert_eq!(also.lens, plan.lens.other());
                state.due(also.lens).retain(|path| *path != plan.target);
            }
            state.drop_job(run.id)?;
            state.save(db)?;
            journal::update(db, run, |trace| {
                let mut stages = trace.stages.iter_mut();
                let asked = |stage: &&mut journal::Stage| {
                    matches!(stage.action, Action::Hunt | Action::Judge)
                };
                let asked = stages.rfind(asked).context("missing hunt")?;
                asked.meter.calls.append(&mut sheet.meter.calls);
                trace.also = sheet.also.take();
                assert!(trace.finished_ms.is_some());
                if trace.seal.is_some() {
                    trace.seal = Some(acceptance::seal(&trace.run, candidate, trace)?);
                }
                Ok(())
            })
        })
    }
}
