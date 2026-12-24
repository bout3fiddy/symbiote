use super::*;

pub(super) struct Question {
    pub(super) plan: Plan,
    pub(super) snapshot: Snapshot,
    pub(super) sheet: Sheet,
    pub(super) asked: Questions,
}

impl Question {
    pub(super) fn ask(
        mut self,
        repo: &Repo,
        run: &Ticket,
        workers: &mut impl Workers,
    ) -> Result<()> {
        assert!(self.sheet.origin.is_some());
        assert!(self.sheet.meter.calls.is_empty());
        assert!(self.asked.more.is_some() || self.asked.other.is_some());
        let (sheet, asked) = (&mut self.sheet, &mut self.asked);
        let done = workers.ask_on(&self.plan, &self.snapshot, sheet, asked);
        repo.found_more(run, self, done.err())
    }
}

impl Round {
    pub(super) fn question(
        &mut self,
        repo: &Repo,
        run: &Trace,
        outcome: Outcome,
    ) -> Result<Option<(Sheet, Questions)>> {
        use Outcome::{Duplicate, NoFinding, Refuted, Unproven};
        let thread = self.hunted.take();
        assert!(run.outcome.is_none());
        let finder = run.finders().last().cloned();
        let is_miss = matches!(outcome, NoFinding | Duplicate | Refuted | Unproven);
        let more = match &finder {
            Some(_) if !is_miss => repo.evidence(run.run.id)?.map(|seen| seen.claim),
            _ => None,
        };
        let (lens, target) = (self.plan.lens.other(), &self.plan.target);
        let is_due = thread.is_some() && self.state.due(lens).contains(target);
        let base = &self.plan.base.head;
        let plain = ["diff", "--quiet", base, "HEAD", "--", target];
        let other = (is_due && repo.git(&plain).is_ok()).then_some(lens);
        let hunter = thread.as_ref().map(|(hunter, _)| hunter.clone());
        let sheet = Sheet {
            meter: Meter {
                model: hunter.or(finder),
                ..Meter::default()
            },
            thread,
            ..Sheet::default()
        };
        assert_ne!(other, Some(self.plan.lens));
        let is_asked = run.has_room() && (more.is_some() || other.is_some());
        assert!(!is_asked || sheet.meter.model.is_some());
        Ok(is_asked.then_some((sheet, Questions { more, other })))
    }
}

impl Controller<'_> {
    pub(super) fn ask_again(
        &self,
        (lock, mut state): (File, State),
        id: u64,
        workers: &mut impl Workers,
    ) -> Result<Record> {
        let repo = self.repo;
        let run = repo.trace(id)?.context("missing trace")?;
        let outcome = run.outcome.context("asked on too early")?;
        assert!(state.jobs.iter().all(|job| job.ticket.id != id));
        assert!(state.asks.iter().any(|ask| ask.id == id));
        match self.recall(&run) {
            Ok((mut question, job)) => {
                let begun = repo.change(|db| state.ask(db, job, true))?;
                question.sheet.origin = repo.origin(id, begun);
                drop(lock);
                question.ask(repo, &run.run, workers)?;
            }
            Err(error) => {
                eprintln!("Run {id} can't be asked on: {error:#}");
                state.asks.retain(|ask| ask.id != id);
                repo.save(&state)?;
            }
        }
        Ok(Record {
            ticket: run.run,
            outcome,
        })
    }

    fn recall(&self, run: &Trace) -> Result<(Question, Intent)> {
        ensure!(run.has_room(), "history full");
        let seen = self.repo.evidence(run.run.id)?;
        let claim = seen.context("missing find")?.claim;
        let finder = run.finders().last().context("missing finder")?;
        let (plan, snapshot) = self.rebuild(run, Some(&claim), Some(finder))?;
        let model = Some(finder.clone());
        let job = Intent {
            ticket: run.run.clone(),
            action: Action::Hunt,
            lens: Some(plan.lens),
            model: model.clone(),
        };
        assert_eq!(plan.target, job.ticket.target);
        let question = Question {
            plan,
            snapshot,
            sheet: Sheet {
                meter: Meter {
                    model,
                    ..Meter::default()
                },
                ..Sheet::default()
            },
            asked: Questions {
                more: Some(claim),
                other: None,
            },
        };
        assert!(question.sheet.thread.is_none());
        Ok((question, job))
    }
}

impl Repo {
    fn found_more(
        &self,
        run: &Ticket,
        question: Question,
        failure: Option<anyhow::Error>,
    ) -> Result<()> {
        let Question {
            plan,
            mut sheet,
            asked,
            ..
        } = question;
        assert_eq!(run.target, plan.target);
        assert_eq!(run.base, plan.base);
        let is_lost = failure.is_some() && sheet.leads.is_empty();
        let label = match sheet.leads.len() {
            0 if is_lost => "error",
            0 => "no_finding",
            _ => "found",
        };
        sheet.meter.reason = failure.as_ref().map(journal::category);
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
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
            if is_lost && asked.more.is_some() {
                state.ask_later(run.id, Some(now_ms()?));
            } else {
                state.asks.retain(|ask| ask.id != run.id);
            }
            state.save(db)?;
            journal::update(db, run.id, |trace| {
                assert_eq!(trace.run.bug, run.bug);
                assert!(trace.finished_ms.is_some());
                trace.also = sheet.also.take().or(trace.also.take());
                trace.asked_on(label, sheet.meter)
            })
        })
    }
}
