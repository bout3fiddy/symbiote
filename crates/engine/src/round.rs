mod attempts;
mod selection;

use super::*;
use acceptance::Delivery;
use attempts::Attempts;
pub(crate) use attempts::clipped;
use selection::{Known, Selection};
use std::fs::File;
use symbiote_core::{Claim, Proof};

struct Round {
    lock: Option<File>,
    state: State,
    ticket: Ticket,
    plan: Plan,
    snapshot: Snapshot,
    attempts: Attempts,
    early: Option<(Result<Reply>, Sheet)>,
    reviewed: Option<Box<(Reply, Sheet)>>,
    hunted: Option<(String, serde_json::Value)>,
}

impl Controller<'_> {
    pub fn round(&mut self, workers: &mut impl Workers) -> Result<Option<Record>> {
        let lock = self.repo.transaction(true)?;
        let mut state = self.repo.state()?;
        if !self.reserve(&mut state)? {
            return Ok(None);
        }
        assert!(state.active.is_none());
        let inventory = self.inventory()?;
        let ticket = Ticket {
            id: state.next_id()?,
            base: inventory.base.clone(),
            target: String::new(),
            proposal: None,
            undo: None,
            bug: None,
        };
        let runtime = if let Some(rt) = inventory.selection(&state) {
            rt
        } else {
            self.intent(&mut state, &ticket, Action::Discover)?;
            let mut sheet = Sheet::default();
            let result = workers.choose(&inventory.choices, &mut sheet.meter);
            self.repo
                .measured(&ticket, sheet, result.as_ref().map(|_| None))?;
            if result.is_err() {
                let run = state.finish(self.repo, ticket, Outcome::Interrupted)?;
                (self.emit)(Event::Finished { run: run.clone() });
                return Ok(Some(run));
            }
            result?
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
        let snapshot = self.repo.snapshot(&plan)?;
        let mut round = Round {
            state,
            lock: Some(lock),
            ticket,
            plan,
            snapshot,
            attempts: Attempts::default(),
            early: None,
            reviewed: None,
            hunted: None,
        };
        let step = round.start(self, selection)?;
        let outcome = round.run(self, workers, step)?;
        round.finish(self, workers, outcome).map(Some)
    }

    fn reserve(&mut self, state: &mut State) -> Result<bool> {
        ensure!(state.active.is_none(), "unfinished operation");
        if state.queue.len() + state.jobs.len() >= state::HISTORY_MAX {
            return Ok(false);
        }
        ensure!(
            self.repo.automatic()? == self.options.delivery.is_some(),
            "the delivery policy changed"
        );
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
        assert!(state.queue.len() + state.jobs.len() < state::HISTORY_MAX);
        assert_eq!(day, state.budget.day);
        assert!(state.budget.rounds <= self.options.rounds_per_day);
        Ok(true)
    }

    fn inventory(&self) -> Result<Inventory> {
        let inventory = self.repo.discover(self.options.runtime)?;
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
    fn start(&mut self, controller: &mut Controller<'_>, selection: Selection) -> Result<Step> {
        let ticket = &mut self.ticket;
        let plan = &self.plan;
        let state = &mut self.state;
        self.attempts.finder = selection.finder;
        if let Some(known) = selection.known {
            self.attempts.resume(known);
        }
        assert!(plan.cursor < plan.targets);
        assert_eq!(ticket.base, plan.base);
        assert!(ticket.proposal.is_none());
        assert!(plan.editable.contains_key(&plan.target));
        ticket.target.clone_from(&plan.target);
        ticket.undo.clone_from(&plan.undo);
        ticket.bug = selection.bug;
        state.reserve(plan, ticket, selection.start.is_some());
        controller.repo.save(state)?;
        let cached = selection.start.is_some() || plan.guards.is_empty();
        controller.repo.update_trace(ticket, |trace| {
            trace.planned(ticket, plan, cached);
            if let Some(Step::Prove(claim)) = &selection.start {
                trace.title = Some(claim.title.clone());
                trace.fingerprint = Some(journal::claim_fingerprint(
                    &plan.target,
                    &claim.probe,
                    claim.existing.as_deref(),
                    &claim.title,
                ));
            }
            Ok(())
        })?;
        (controller.emit)(Event::Reserved {
            id: ticket.id,
            path: plan.target.clone(),
        });
        let fresh = || Step::start(None, !plan.guards.is_empty());
        let step = selection.start.unwrap_or_else(fresh);
        self.evidence(controller.repo, &step)?;
        Ok(step)
    }

    fn run(
        &mut self,
        controller: &mut Controller<'_>,
        workers: &mut impl Workers,
        mut step: Step,
    ) -> Result<Outcome> {
        for _ in 0..journal::STAGES_MAX {
            assert!(self.lock.is_some());
            assert_eq!(self.ticket.target, self.plan.target);
            assert_eq!(self.ticket.base, self.plan.base);
            if let Step::Stop(outcome) = step {
                return Ok(outcome);
            }
            let settled = self.early.is_some() || matches!(step, Step::Publish(_));
            if !settled && (controller.options.stop)() {
                return Ok(Outcome::Interrupted);
            }
            let action = step.action().context("terminal step")?;
            controller.intent(&mut self.state, &self.ticket, action)?;
            if let Step::Publish(candidate) = step {
                let (plan, snapshot) = (&self.plan, &self.snapshot);
                controller.publish(&self.state, &mut self.ticket, plan, snapshot, &candidate)?;
                return Ok(Outcome::Ready);
            }
            let is_gated = controller.options.delivery.is_some();
            let (result, mut sheet) = match self.early.take() {
                Some(done) => done,
                None => self.dispatch(controller.repo, workers, &step, is_gated)?,
            };
            let verified = sheet.verified.take();
            if action == Action::Repair {
                self.reviewed = sheet.reviewed.take();
                assert!(self.reviewed.is_none() || verified.is_some());
            }
            step = self.record(controller.repo, step, result, sheet)?;
            let known = match step {
                Step::Judge(_) => self
                    .attempts
                    .approval
                    .take()
                    .map(|m| (Reply::Judge(true), m)),
                Step::Verify(_) => verified.map(|done| *done),
                Step::Review(_) => self.reviewed.take().map(|done| *done),
                _ => None,
            };
            if let Some((reply, sheet)) = known {
                assert!(self.early.is_none());
                self.early = Some((Ok(reply), sheet));
            }
        }
        anyhow::bail!("round exceeded stage limit")
    }

    fn dispatch(
        &mut self,
        repo: &Repo,
        workers: &mut impl Workers,
        step: &Step,
        is_gated: bool,
    ) -> Result<(Result<Reply>, Sheet)> {
        let action = step.action().context("terminal step")?;
        let mut sheet = self.attempts.sheet(step, &self.state, &self.plan);
        sheet.fast = is_gated;
        self.suspend(repo)?;
        assert!(self.lock.is_none());
        assert!(self.state.active.is_none());
        assert!(self.early.is_none());
        let result = match step {
            Step::Judge(proof) if self.attempts.failures.is_empty() => {
                self.judge(repo, workers, step, proof, &mut sheet)
            }
            _ => workers.execute(step, &self.plan, &self.snapshot, &mut sheet),
        };
        self.resume(repo, action)?;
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
        let mut spent = self.attempts.sheet(&repair, &self.state, &self.plan);
        spent.fast = sheet.fast;
        assert!(spent.correction.is_none());
        let (result, early) = workers.execute_both(
            &self.plan,
            (step, &self.snapshot, sheet),
            (&repair, &spare, &mut spent),
        );
        match early {
            Some(reply) if matches!(result, Ok(Reply::Judge(true))) => {
                self.early = Some((reply, spent));
            }
            _ => sheet.discard(spent),
        }
        assert!(self.early.is_none() || result.is_ok());
        result
    }

    fn suspend(&mut self, repo: &Repo) -> Result<()> {
        assert!(self.lock.is_some());
        self.state.park(self.ticket.id)?;
        repo.save(&self.state)?;
        drop(self.lock.take());
        assert!(self.lock.is_none());
        assert!(self.state.active.is_none());
        Ok(())
    }

    fn resume(&mut self, repo: &Repo, action: Action) -> Result<()> {
        assert!(self.lock.is_none());
        self.lock = Some(repo.transaction(true)?);
        self.state = repo.state()?;
        self.state.unpark(&self.ticket, action)
    }

    fn record(
        &mut self,
        repo: &Repo,
        step: Step,
        mut result: Result<Reply>,
        mut sheet: Sheet,
    ) -> Result<Step> {
        assert!(self.lock.is_some());
        assert_eq!(self.state.active.as_ref().map(|j| j.action), step.action());
        self.observe(repo, &mut result, &mut sheet)?;
        let paths = self.patch(&step, &mut result, &mut sheet);
        self.attempts
            .observe(&step, &mut result, &mut sheet, &self.plan);
        if matches!(step, Step::Hunt) {
            self.hunted.clone_from(&self.attempts.thread);
        }
        self.adopt(repo, &step, &mut result, &mut sheet)?;
        let revise = self.attempts.retry(&step, &result, &sheet);
        let partial = sheet.meter.differential_pass || sheet.fast;
        repo.measured(&self.ticket, sheet, result.as_ref().map(Some))?;
        if let Some(paths) = paths {
            assert!(matches!(step, Step::Repair(_)));
            assert!(!paths.is_empty());
            assert!(paths.len() <= self.plan.max_files);
            repo.update_trace(&self.ticket, |trace| {
                trace.changed = paths;
                Ok(())
            })?;
        }
        if let Some(next) = revise
            && !(matches!(next, Step::Repair(_)) && self.is_overspent(repo)?)
        {
            assert!(matches!(next, Step::Hunt | Step::Repair(_)));
            assert!(result.is_ok());
            return Ok(next);
        }
        let Ok(reply) = result else {
            return Ok(Step::Stop(Outcome::Interrupted));
        };
        self.cache_baseline(repo, &reply, partial)?;
        let mut next = step
            .advance(reply)
            .map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
        if let Step::Repair(proof) = &mut next {
            self.attempts.prepare_repair(proof);
        }
        self.evidence(repo, &next)?;
        Ok(next)
    }

    fn adopt(
        &mut self,
        repo: &Repo,
        step: &Step,
        result: &mut Result<Reply>,
        sheet: &mut Sheet,
    ) -> Result<()> {
        let (None, Ok(Reply::Hunt(Some(claim)) | Reply::Recurrence(claim))) =
            (self.ticket.bug, &*result)
        else {
            return Ok(());
        };
        assert!(matches!(step, Step::Hunt | Step::Baseline));
        let finder = self.attempts.finder.clone();
        self.ticket.bug = repo.adopt(&self.plan, claim, finder)?;
        if self.ticket.bug.is_none() {
            sheet.meter.reason = Some("open_bug".into());
            *result = Ok(match step {
                Step::Hunt => Reply::KnownFinding,
                _ => Reply::Baseline(false),
            });
        }
        assert!(self.ticket.bug.is_some() || sheet.meter.reason.is_some());
        Ok(())
    }

    fn is_overspent(&self, repo: &Repo) -> Result<bool> {
        use symbiote_core::bug::{NANO_USD_MAX, nano_usd};
        let bug = self.ticket.bug.context("repair without a bug")?;
        let runs = crate::bugs::tried(&repo.database()?, bug)?;
        assert!(!runs.is_empty());
        assert!(runs.last().is_some_and(|run| run.outcome.is_none()));
        Ok(nano_usd(&runs) >= NANO_USD_MAX)
    }

    fn observe(
        &mut self,
        repo: &Repo,
        result: &mut Result<Reply>,
        sheet: &mut Sheet,
    ) -> Result<()> {
        if let Ok(Reply::Recurrence(claim)) = result
            && let Some(path) = &claim.existing
        {
            if let Some(focused) = repo.for_test(&self.plan, path)? {
                assert!(!focused.retain_regression);
                self.focus(repo, focused)?;
            } else {
                sheet.meter.reason = Some("unknown_test_owner".to_owned());
                *result = Ok(Reply::Baseline(false));
            }
        }
        if let Ok(Reply::Locate(Some(path))) = result {
            let runtime = self.plan.recipe.runtime;
            let found = repo.discover_base(self.plan.base.clone(), Some(runtime))?;
            let (lens, model) = (
                symbiote_core::Lens::Break,
                self.plan.hunter_model.as_deref(),
            );
            let mut focused = repo.plan_for_target(found, runtime, path, Some(lens), model)?;
            focused.report = self.plan.report.take();
            (focused.knobs, focused.turn) = (self.plan.knobs, self.plan.turn.take());
            self.focus(repo, focused)?;
        }
        if let Some((failures, unparsed)) = sheet.baseline_observed.take() {
            self.state
                .record_baseline(self.plan.key(), failures, unparsed);
            repo.save(&self.state)?;
        }
        Ok(())
    }

    fn focus(&mut self, repo: &Repo, plan: Plan) -> Result<()> {
        ensure!(plan.base == self.ticket.base, "base changed during refocus");
        assert_eq!(plan.recipe.runtime, self.plan.recipe.runtime);
        self.plan = plan;
        self.snapshot = repo.snapshot(&self.plan)?;
        self.ticket.target.clone_from(&self.plan.target);
        repo.update_trace(&self.ticket, |trace| {
            trace.planned(&self.ticket, &self.plan, trace.cached);
            Ok(())
        })
    }

    fn cache_baseline(&mut self, repo: &Repo, reply: &Reply, partial: bool) -> Result<()> {
        let record = match reply {
            Reply::Verify { checks: true, .. } => {
                !partial && self.state.baseline != self.plan.key()
            }
            Reply::Baseline(true) => self.plan.guards.is_empty(),
            _ => false,
        };
        if record {
            assert!(!matches!(reply, Reply::Verify { .. }) || !partial);
            self.state.record_baseline(self.plan.key(), vec![], false);
            assert_eq!(self.state.baseline, self.plan.key());
            assert!(self.state.baseline_entry(&self.plan.key()).is_some());
            repo.save(&self.state)?;
        }
        Ok(())
    }

    fn evidence(&self, repo: &Repo, step: &Step) -> Result<()> {
        let ticket = &self.ticket;
        let id = ticket.id;
        let evidence = match step {
            Step::Prove(claim) => Some(serde_json::json!({"run":ticket,"claim":claim})),
            Step::Judge(proof) | Step::Repair(proof) => {
                Some(serde_json::json!({"run":ticket,"proof":proof}))
            }
            Step::Verify(candidate) => {
                Some(serde_json::json!({"run":ticket,"candidate":candidate}))
            }
            _ => None,
        };
        if let Some(value) = evidence {
            assert!(ticket.proposal.is_none());
            assert_eq!(value["run"]["id"], id);
            assert_eq!(value["run"]["target"], self.plan.target);
            repo.prove(id, &value)?;
        }
        Ok(())
    }

    fn follow_up(&mut self, repo: &Repo, outcome: Outcome) -> Option<(Sheet, Questions)> {
        use Outcome::{Duplicate, Interrupted, NoFinding, Refuted, Unproven};
        let thread = self.hunted.take().filter(|_| outcome != Interrupted)?;
        let finder = self.attempts.finder.as_ref();
        assert!(finder.is_none_or(|model| *model == thread.0));
        let more = !matches!(outcome, NoFinding | Duplicate | Refuted | Unproven);
        let (lens, target) = (self.plan.lens.other(), &self.plan.target);
        let base = &self.plan.base.head;
        let is_same = repo
            .git(&["diff", "--quiet", base, "HEAD", "--", target])
            .is_ok();
        let files = self.state.due(lens);
        let is_due = is_same && files.contains(target);
        files.retain(|path| !is_due || path != target);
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
        let follow_up = self.follow_up(controller.repo, outcome);
        let state = &mut self.state;
        let ticket = self.ticket;
        assert!(self.lock.is_some());
        assert!(state.jobs.iter().all(|j| j.ticket.id != ticket.id));
        if matches!(outcome, Outcome::Ready | Outcome::Landed) {
            assert!(ticket.proposal.is_some());
        }
        let trace = controller.repo.trace(ticket.id)?;
        match &controller.options.delivery {
            _ if outcome != Outcome::Ready => {}
            None => state.waiting.offer(ticket.id),
            Some(policy) if trace.is_some_and(|run| run.clean_suite()) => {
                let policy = policy.clone();
                state.enqueue(Delivery::prepare(controller.repo, &ticket, policy)?);
            }
            Some(_) => {}
        }
        let record = state.finish(controller.repo, ticket, outcome)?;
        (controller.emit)(Event::Finished {
            run: record.clone(),
        });
        drop(self.lock);
        if let Some((mut sheet, asked)) = follow_up {
            workers.ask_on(&self.plan, &self.snapshot, &mut sheet, asked);
            controller
                .repo
                .found_more(&record.ticket, &self.plan, sheet, asked.other)?;
        }
        Ok(record)
    }
}

impl Repo {
    fn found_more(
        &self,
        ticket: &Ticket,
        plan: &Plan,
        mut sheet: Sheet,
        other: Option<symbiote_core::Lens>,
    ) -> Result<()> {
        assert_eq!(ticket.target, plan.target);
        assert!(sheet.also.iter().all(|also| Some(also.lens) == other));
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        for (target, claim) in sheet.leads.drain(..) {
            self.add_bug(&Bug {
                target: Some(target),
                runtime: Some(plan.recipe.runtime),
                claim: Some(claim),
                finder: sheet.meter.model.clone(),
                ..Bug::default()
            })?;
        }
        if let Some(lens) = other.filter(|_| sheet.also.is_none()) {
            state.put_back(lens, &plan.target);
        }
        self.save(&state)?;
        let proof = self.inspect(ticket.id, true)?;
        let candidate = &proof["evidence"]["candidate"];
        self.update_trace(ticket, |trace| {
            let mut stages = trace.stages.iter_mut();
            let asked =
                |stage: &&mut journal::Stage| matches!(stage.action, Action::Hunt | Action::Judge);
            let asked = stages.rfind(asked).context("missing hunt")?;
            asked.meter.calls.append(&mut sheet.meter.calls);
            trace.also = sheet.also.take();
            assert!(trace.finished_ms.is_some());
            if trace.seal.is_some() {
                trace.seal = Some(acceptance::seal(&trace.run, candidate, trace)?);
            }
            Ok(())
        })
    }
}
