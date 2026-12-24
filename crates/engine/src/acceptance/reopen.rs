use super::*;
use crate::learning::FREE_MISSES_MAX;
use crate::state::{
    HISTORY_MAX, PROVEN_ATTEMPT, PROVEN_ATTEMPTS_MAX, PROVEN_FAILURE_BYTES_MAX, ProvenBug, Undo,
};

impl Repo {
    pub fn resume<R: Remote>(&self, open: impl FnOnce() -> Result<R>) -> Result<Option<u64>> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        let Some(id) = state.suspended else {
            return Ok(None);
        };
        assert!(id <= state.sequence);
        let policy = self.binding()?;
        let mut remote = open()?;
        let head = remote.current(&policy)?;
        ensure!(sha(&head), "invalid default branch head");
        let gate = remote.checks(&policy, &policy.branch, &head)?;
        if gate == Gate::Failed {
            remote.rerun(&policy, &policy.branch, &head)?;
        }
        if gate != Gate::Passed {
            return Ok(None);
        }
        state.release();
        self.save(&state)?;
        assert!(self.state()?.suspended.is_none());
        Ok(Some(id))
    }

    pub(super) fn refuse(
        &self,
        state: &mut State,
        job: &Delivery,
        run: Ticket,
        gate: Gate,
        reason: &str,
    ) -> Result<Value> {
        assert!(matches!(job.phase, Phase::Preparing | Phase::Checking(_)));
        let closed = self.end_job(state, job, Outcome::Stale, gate)?;
        self.explain(state, &run, reason)?;
        Ok(closed)
    }

    pub(super) fn explain(&self, state: &mut State, run: &Ticket, reason: &str) -> Result<()> {
        assert!(!reason.is_empty());
        assert!(state.deliveries().all(|job| job.id != run.id));
        let reason = crate::round::clipped(reason, PROVEN_FAILURE_BYTES_MAX);
        state.explain_proven(run.id, &reason);
        self.update_trace(run, |trace| {
            let last = trace.stages.last_mut().context("missing stage")?;
            last.meter.summary = Some(reason);
            Ok(())
        })?;
        self.save(state)
    }

    pub(crate) fn reopen(&self, state: &mut State, run: &Ticket, outcome: Outcome) -> Result<()> {
        let reason = match outcome {
            Outcome::Stale => Some("The earlier patch no longer verifies on this revision."),
            Outcome::Rejected => Some("The earlier patch was refused by a later review or check."),
            Outcome::Interrupted => None,
            _ => return Ok(()),
        };
        assert!(state.jobs.iter().all(|job| job.ticket.id != run.id));
        let trace = self.trace(run.id)?.context("missing trace")?;
        let known = |key: &String| state.proven.iter().any(|bug| bug.fingerprint == *key);
        if trace.unanswered() && !trace.fingerprint.as_ref().is_some_and(known) {
            return self.look_again(state, &trace);
        }
        let (Some(runtime), Some(title), Some(fingerprint)) =
            (trace.runtime, trace.title, trace.fingerprint)
        else {
            return Ok(());
        };
        let (attempts, last_failure) = if let Some(reason) = reason {
            let delivered = self
                .traces(HISTORY_MAX as u64)?
                .iter()
                .filter(|t| t.fingerprint.as_ref() == Some(&fingerprint) && t.delivery.is_some())
                .count();
            assert!(delivered <= HISTORY_MAX);
            state.clear_proven(&fingerprint);
            let attempts = u32::try_from(delivered.max(1))? * PROVEN_ATTEMPT;
            (attempts.min(PROVEN_ATTEMPTS_MAX), Some(reason.to_owned()))
        } else {
            let prior = state.proven.iter().find(|b| b.fingerprint == fingerprint);
            (1, prior.and_then(|bug| bug.last_failure.clone()))
        };
        state.record_proven(ProvenBug {
            id: run.id,
            base: run.base.clone(),
            runtime,
            target: run.target.clone(),
            title,
            fingerprint,
            attempts,
            last_failure,
            undo: run.undo.clone(),
        });
        assert!(state.proven.iter().any(|bug| bug.id == run.id));
        Ok(())
    }

    pub fn redo(&self, id: u64, why: &str) -> Result<Value> {
        assert!(id > 0);
        let _lock = self.transaction(true)?;
        self.refresh()?;
        let mut state = self.state()?;
        let trace = self.trace(id)?.context("unknown run")?;
        let why = crate::round::clipped(why.trim(), PROVEN_FAILURE_BYTES_MAX / 2);
        ensure!(!why.is_empty(), "say what the next fix should do better");
        ensure!(
            trace.outcome == Some(Outcome::Landed) && trace.run.undo.is_none(),
            "run {id} merged no fix that can be taken back"
        );
        let commit = trace.run.proposal.context("missing proposal")?.commit;
        let undo = Some(Undo { commit, why });
        let runtime = trace.runtime.context("missing runtime")?;
        let target = trace.run.target;
        let bug = (trace.fingerprint.context("missing probe")?, undo.clone());
        ensure!(
            !self.overspent()?.contains(&bug),
            "the same request has already used up its money"
        );
        let found = self.discover(Some(runtime))?;
        let mut plan = self.plan_for_target(found, runtime, &target, trace.lens, None)?;
        plan.take_back(undo);
        assert_eq!(plan.undo, bug.1);
        self.snapshot(&plan)?;
        state.clear_proven(&bug.0);
        state.record_proven(ProvenBug {
            id,
            base: plan.base,
            runtime,
            target,
            title: trace.title.context("missing title")?,
            fingerprint: bug.0,
            attempts: 1,
            last_failure: None,
            undo: bug.1,
        });
        self.save(&state)?;
        assert!(state.proven.iter().any(|bug| bug.undo.is_some()));
        Ok(json!(state.proven.last()))
    }

    fn look_again(&self, state: &mut State, missed: &crate::Trace) -> Result<()> {
        let target = &missed.run.target;
        let misses = self.traces(HISTORY_MAX as u64)?;
        let misses = misses.iter().filter(|t| {
            t.outcome == Some(Outcome::Interrupted)
                && t.unanswered()
                && (&t.run.target, t.lens) == (target, missed.lens)
        });
        assert_eq!(missed.outcome, Some(Outcome::Interrupted));
        assert!(missed.run.id <= state.sequence);
        if misses.count() <= FREE_MISSES_MAX && !target.is_empty() {
            state.put_back(missed.lens.unwrap_or_default(), target);
        }
        Ok(())
    }
}
