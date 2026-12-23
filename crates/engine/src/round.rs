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
    early: Option<(Result<Reply>, Meter)>,
    reviewed: Option<Box<(Reply, Meter)>>,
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
        state.sequence = state.sequence.checked_add(1).context("run id exhausted")?;
        let id = state.sequence;
        assert!(id > 0);
        assert!(state.recent.iter().all(|r| r.ticket.id < id));
        let ticket = Ticket {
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
        let mut plan = self.repo.plan_with_hunters(
            inventory,
            runtime,
            &state.revision,
            state.cursor,
            workers.hunters(),
            now_ms()?,
        )?;
        let selection = Selection::resolve(self.repo, &state, &mut plan);
        if let Some(trial) = self.options.trial {
            selection.join(trial, self.repo, &mut plan)?;
        }
        ensure!(ticket.base == plan.base, "base changed during selection");
        assert_eq!(plan.recipe.runtime, runtime);
        if selection.claim.is_none() && state.jobs.iter().any(|j| j.ticket.target == plan.target) {
            return Ok(None);
        }
        assert!(!state.jobs.iter().any(|j| j.ticket.target == plan.target));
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
        let red_claim = selection.claim;
        self.attempts.consumed_seed = selection.seed;
        self.attempts.finder = selection.finder;
        if let Some(known) = selection.known {
            self.attempts.resume(known);
        }
        assert!(plan.cursor < plan.targets);
        assert_eq!(ticket.id, state.sequence);
        assert_eq!(ticket.base, plan.base);
        assert!(ticket.proposal.is_none());
        assert!(plan.editable.contains_key(&plan.target));
        state.changes = plan.changes.clone();
        state.changes_break = plan.changes_break.clone();
        if let Some(removed) = plan.removed_checks.clone() {
            state.removed_checks = removed;
        }
        if red_claim.is_none() {
            let waiting = state.due(plan.lens);
            waiting.retain(|p| p != &plan.target);
            assert!(!waiting.contains(&plan.target));
            if plan.reset_visits {
                state.visited.clear();
            }
            state.visited.insert(plan.visit);
            state.revision = plan.key();
            state.cursor = (plan.cursor + 1) % plan.targets;
            assert!(state.cursor < plan.targets);
            assert!(state.visited.contains(&plan.visit));
        }
        ticket.target.clone_from(&plan.target);
        state.active = Some(state::Intent {
            ticket: ticket.clone(),
            action: Action::Plan,
            lens: Some(plan.lens),
            model: plan.hunter_model.clone(),
        });
        controller.repo.save(state)?;
        let cached = red_claim.is_some() || plan.guards.is_empty();
        controller.repo.update_trace(ticket, |trace| {
            trace.planned(ticket, plan, cached);
            if let Some(claim) = &red_claim {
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
        let step = Step::start(red_claim, !plan.guards.is_empty());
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
            let (result, mut meter) = match self.early.take() {
                Some(done) => done,
                None => self.dispatch(controller.repo, workers, &step, is_gated)?,
            };
            let verified = meter.verified.take();
            if action == Action::Repair {
                self.reviewed = meter.reviewed.take();
                assert!(self.reviewed.is_none() || verified.is_some());
            }
            step = self.record(controller.repo, step, result, meter)?;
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
            if let Some((reply, meter)) = known {
                assert!(self.early.is_none());
                self.early = Some((Ok(reply), meter));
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
    ) -> Result<(Result<Reply>, Meter)> {
        let action = step.action().context("terminal step")?;
        let mut meter = self.attempts.meter(step, &self.state, &self.plan);
        meter.fast = is_gated;
        self.suspend(repo)?;
        assert!(self.lock.is_none());
        assert!(self.state.active.is_none());
        assert!(self.early.is_none());
        let result = match step {
            Step::Judge(proof) if self.attempts.failures.is_empty() => {
                self.judge(repo, workers, step, proof, &mut meter)
            }
            _ => workers.execute(step, &self.plan, &self.snapshot, &mut meter),
        };
        self.resume(repo, action)?;
        Ok((result, meter))
    }

    fn judge(
        &mut self,
        repo: &Repo,
        workers: &mut impl Workers,
        step: &Step,
        proof: &Proof,
        meter: &mut Meter,
    ) -> Result<Reply> {
        let spare = repo.snapshot(&self.plan)?;
        let repair = Step::Repair(proof.clone());
        let mut spent = self.attempts.meter(&repair, &self.state, &self.plan);
        spent.fast = meter.fast;
        assert!(spent.correction.is_none());
        let (result, early) = workers.execute_both(
            &self.plan,
            (step, &self.snapshot, meter),
            (&repair, &spare, &mut spent),
        );
        match early {
            Some(reply) if matches!(result, Ok(Reply::Judge(true))) => {
                self.early = Some((reply, spent));
            }
            _ => meter.discard(spent),
        }
        assert!(self.early.is_none() || result.is_ok());
        result
    }

    fn suspend(&mut self, repo: &Repo) -> Result<()> {
        let intent = self.state.active.take().context("missing worker intent")?;
        assert_eq!(intent.ticket.id, self.ticket.id);
        assert!(self.lock.is_some());
        assert!(!matches!(intent.action, Action::Publish | Action::Land));
        assert!(
            self.state
                .jobs
                .iter()
                .all(|j| j.ticket.id != intent.ticket.id)
        );
        self.state.jobs.push(intent);
        repo.save(&self.state)?;
        drop(self.lock.take());
        Ok(())
    }

    fn resume(&mut self, repo: &Repo, action: Action) -> Result<()> {
        assert!(self.lock.is_none());
        self.lock = Some(repo.transaction(true)?);
        self.state = repo.state()?;
        ensure!(self.state.active.is_none(), "unexpected pending operation");
        let index = self
            .state
            .jobs
            .iter()
            .position(|j| j.ticket.id == self.ticket.id && j.action == action)
            .context("lost job")?;
        ensure!(
            self.ticket.id <= self.state.sequence,
            "lost worker sequence"
        );
        let resumed = self.state.jobs.remove(index);
        ensure!(
            resumed.ticket.base == self.ticket.base && resumed.ticket.target == self.ticket.target,
            "worker ticket changed"
        );
        assert_eq!(resumed.action, action);
        assert!(
            self.state
                .jobs
                .iter()
                .all(|j| j.ticket.id != self.ticket.id)
        );
        self.state.active = Some(resumed);
        Ok(())
    }

    fn record(
        &mut self,
        repo: &Repo,
        step: Step,
        mut result: Result<Reply>,
        mut meter: Meter,
    ) -> Result<Step> {
        assert!(self.lock.is_some());
        assert_eq!(self.state.active.as_ref().map(|j| j.action), step.action());
        self.observe(repo, &mut result, &mut meter)?;
        let paths = self.patch(&step, &mut result, &mut meter);
        self.attempts
            .observe(&step, &mut result, &mut meter, &self.plan);
        if matches!(step, Step::Hunt) {
            self.hunted.clone_from(&self.attempts.thread);
        }
        let revise = self.attempts.retry(&step, &result, &meter);
        let partial = meter.differential_pass || meter.fast;
        repo.measured(&self.ticket, meter, result.as_ref().map(Some))?;
        if let Some(paths) = paths {
            assert!(matches!(step, Step::Repair(_)));
            assert!(!paths.is_empty());
            assert!(paths.len() <= self.plan.max_files);
            repo.update_trace(&self.ticket, |trace| {
                trace.changed = paths;
                Ok(())
            })?;
        }
        if let Some(next) = revise {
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

    fn observe(
        &mut self,
        repo: &Repo,
        result: &mut Result<Reply>,
        meter: &mut Meter,
    ) -> Result<()> {
        if let Ok(Reply::Recurrence(claim)) = result
            && let Some(path) = &claim.existing
        {
            if let Some(focused) = repo.for_test(&self.plan, path)? {
                ensure!(
                    focused.base == self.ticket.base,
                    "base changed during refocus"
                );
                assert_eq!(focused.recipe.runtime, self.plan.recipe.runtime);
                assert!(!focused.retain_regression);
                self.plan = focused;
                self.snapshot = repo.snapshot(&self.plan)?;
                self.ticket.target.clone_from(&self.plan.target);
                repo.update_trace(&self.ticket, |trace| {
                    trace.planned(&self.ticket, &self.plan, false);
                    Ok(())
                })?;
            } else {
                meter.reason = Some("unknown_test_owner".to_owned());
                *result = Ok(Reply::Baseline(false));
            }
        }
        if matches!(result, Ok(Reply::Hunt(Some(_))))
            && let Some(known) = self.attempts.replace_known()
        {
            self.state.clear_proven(&known);
        }
        if let Some((failures, unparsed)) = meter.baseline_observed.take() {
            self.state
                .record_baseline(self.plan.key(), failures, unparsed);
            repo.save(&self.state)?;
        }
        Ok(())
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
            state::atomic(
                &repo.state_dir,
                &format!("proof-{id}.json"),
                &serde_json::to_vec_pretty(&value)?,
            )?;
        }
        Ok(())
    }

    fn follow_up(&mut self, repo: &Repo, outcome: Outcome) -> Option<(Meter, Questions)> {
        use Outcome::{Duplicate, Interrupted, NoFinding, Unproven};
        let thread = self.hunted.take().filter(|_| outcome != Interrupted)?;
        let finder = self.attempts.finder.as_ref();
        assert!(finder.is_none_or(|model| *model == thread.0));
        let more = !matches!(outcome, NoFinding | Duplicate | Unproven);
        let (lens, target) = (self.plan.lens.other(), &self.plan.target);
        let base = &self.plan.base.head;
        let is_same = repo
            .git(&["diff", "--quiet", base, "HEAD", "--", target])
            .is_ok();
        let files = self.state.due(lens);
        let is_due = is_same && files.contains(target);
        files.retain(|path| !is_due || path != target);
        let other = is_due.then_some(lens);
        let meter = Meter {
            model: Some(thread.0.clone()),
            thread: Some(thread),
            ..Default::default()
        };
        assert!(meter.calls.is_empty());
        assert_ne!(other, Some(self.plan.lens));
        (more || is_due).then_some((meter, Questions { more, other }))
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
        self.attempts.finish(state, &ticket, &self.plan, outcome);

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
        if let Some((mut meter, asked)) = follow_up {
            workers.ask_on(&self.plan, &self.snapshot, &mut meter, asked);
            controller
                .repo
                .found_more(&record.ticket, &self.plan, meter, asked.other)?;
        }
        Ok(record)
    }
}

impl Repo {
    fn found_more(
        &self,
        ticket: &Ticket,
        plan: &Plan,
        mut meter: Meter,
        other: Option<symbiote_core::Lens>,
    ) -> Result<()> {
        assert_eq!(ticket.target, plan.target);
        assert!(meter.also.iter().all(|also| Some(also.lens) == other));
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        for claim in meter.leads.drain(..) {
            let key = journal::fingerprint(&plan.target, &claim.probe);
            state.push_sim_claim(state::SimClaim {
                seed: u64::from_str_radix(&key[..16], 16)?,
                steps: 1,
                runtime: plan.recipe.runtime,
                target: plan.target.clone(),
                claim,
                finder: meter.model.clone(),
            });
        }
        if let Some(lens) = other.filter(|_| meter.also.is_none()) {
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
            asked.meter.calls.append(&mut meter.calls);
            trace.also = meter.also.take();
            assert!(trace.finished_ms.is_some());
            if trace.seal.is_some() {
                trace.seal = Some(acceptance::seal(&trace.run, candidate, trace)?);
            }
            Ok(())
        })
    }
}
