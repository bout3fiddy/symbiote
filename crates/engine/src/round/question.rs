use super::*;
use symbiote_core::bug::is_real;

pub(super) struct Question {
    pub(super) plan: Plan,
    pub(super) snapshot: Snapshot,
    pub(super) sheet: Sheet,
    pub(super) claim: Claim,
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
        let done = workers.ask_on(&self.plan, &self.snapshot, &mut self.sheet, &self.claim);
        repo.found_more(run, self, done.err())
    }
}

impl Round {
    pub(super) fn question(
        &mut self,
        repo: &Repo,
        run: &Trace,
        outcome: Outcome,
    ) -> Result<Option<(Sheet, Claim)>> {
        let thread = self.hunted.take();
        assert!(run.outcome.is_none());
        let finder = repo.finder(run)?;
        if finder.is_none() || !is_real(outcome) || !run.has_room() {
            return Ok(None);
        }
        let hunter = thread.as_ref().map(|(hunter, _)| hunter.clone());
        let sheet = Sheet {
            meter: Meter {
                model: hunter.or(finder),
                ..Meter::default()
            },
            thread,
            ..Sheet::default()
        };
        assert!(sheet.meter.model.is_some());
        let seen = repo.evidence(run.run.id)?;
        Ok(seen.map(|seen| (sheet, seen.claim)))
    }
}

impl Controller<'_> {
    pub(super) fn ask_again(&self, mut state: State, id: u64) -> Result<Turn> {
        let repo = self.repo;
        let run = repo.trace(id)?.context("missing trace")?;
        let outcome = run.outcome.context("asked on too early")?;
        assert!(id <= state.sequence);
        assert!(state.asks.iter().any(|ask| ask.id == id));
        let ticket = run.run.clone();
        let record = Record { ticket, outcome };
        match self.recall(&run) {
            Ok(mut question) => {
                let begun = repo.change(|db| state.ask(db, id))?;
                question.sheet.origin = repo.origin(id, begun);
                return Ok(Turn::Ask(Box::new((record, question))));
            }
            Err(error) => {
                eprintln!("Run {id} can't be asked on: {error:#}");
                state.answered(id);
                repo.save(&state)?;
            }
        }
        Ok(Turn::Ended(Box::new(record)))
    }

    fn recall(&self, run: &Trace) -> Result<Question> {
        ensure!(run.has_room(), "history full");
        let seen = self.repo.evidence(run.run.id)?;
        let claim = seen.context("missing find")?.claim;
        let model = self.repo.finder(run)?;
        ensure!(model.is_some(), "no finder, or asked on already");
        let (plan, snapshot) = self.rebuild(run, Some(&claim), model.as_deref())?;
        assert_eq!(plan.target, run.run.target);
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
            claim,
        };
        assert!(question.sheet.thread.is_none());
        Ok(question)
    }
}

impl Repo {
    fn finder(&self, run: &Trace) -> Result<Option<String>> {
        let Some(bug) = run.run.bug else {
            return Ok(None);
        };
        let mut runs = bugs::runs_on(&self.store().open()?, bug)?;
        let is_asked = |seen: &Trace| {
            seen.fingerprint == run.fingerprint
                && seen.outcome.is_some_and(is_real)
                && seen.is_asked_on()
        };
        if runs.iter().any(is_asked) {
            return Ok(None);
        }
        runs.retain(|seen| seen.run.id <= run.run.id);
        assert!(runs.last().is_some_and(|own| own.run.id == run.run.id));
        assert!(runs.iter().rev().skip(1).all(|run| run.outcome.is_some()));
        Ok(runs.iter().flat_map(Trace::finders).last().cloned())
    }

    fn found_more(
        &self,
        run: &Ticket,
        question: Question,
        failure: Option<anyhow::Error>,
    ) -> Result<()> {
        let Question {
            plan, mut sheet, ..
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
        let cut_off = failure.as_ref();
        let cut_off = cut_off.map(|error| BudgetStop::cut_off(error, &sheet.meter));
        let cut_off = cut_off.transpose()?;
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        self.change(|db| {
            for lead in &sheet.leads {
                assert!(lead.finder.is_some());
                line::add(db, &lead.clone().draft())?;
            }
            match cut_off.filter(|_| is_lost) {
                Some(by) => state.ask_later(run.id, by),
                None => state.answered(run.id),
            }
            state.save(db)?;
            journal::update(db, run.id, |trace| {
                assert_eq!(trace.run.bug, run.bug);
                assert!(trace.finished_ms.is_some());
                trace.asked_on(label, sheet.meter)
            })
        })
    }
}
