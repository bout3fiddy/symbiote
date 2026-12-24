use super::*;
use crate::state::{HISTORY_MAX, REASON_BYTES_MAX, Undo};
use crate::{bugs::Bug, learning::FREE_MISSES_MAX, round::clipped};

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
        run: &Ticket,
        gate: Gate,
        reason: &str,
    ) -> Result<Value> {
        assert!(matches!(job.phase, Phase::Preparing | Phase::Checking(_)));
        assert_eq!(job.id, run.id);
        let closed = self.end_job(state, job, Outcome::Stale, gate)?;
        self.explain(run, reason)?;
        Ok(closed)
    }

    pub(super) fn explain(&self, run: &Ticket, reason: &str) -> Result<()> {
        assert!(!reason.is_empty());
        let reason = clipped(reason, REASON_BYTES_MAX);
        self.update_trace(run, |trace| {
            assert!(trace.delivery.is_some());
            let last = trace.stages.last_mut().context("missing stage")?;
            last.meter.summary = Some(reason);
            Ok(())
        })
    }

    pub fn redo(&self, id: u64, why: &str) -> Result<Value> {
        assert!(id > 0);
        let _lock = self.transaction(true)?;
        self.refresh()?;
        let trace = self.trace(id)?.context("unknown run")?;
        let why = clipped(why.trim(), REASON_BYTES_MAX / 2);
        ensure!(!why.is_empty(), "say what the next fix should do better");
        ensure!(
            trace.outcome == Some(Outcome::Landed) && trace.run.undo.is_none(),
            "run {id} merged no fix that can be taken back"
        );
        let finder = trace.finder().cloned();
        let commit = trace.run.proposal.context("missing proposal")?.commit;
        let undo = Some(Undo { commit, why });
        let runtime = trace.runtime.context("missing runtime")?;
        let claim = self.evidence(id)?.context("missing proof")?.claim;
        let target = trace.run.target;
        let found = self.discover(Some(runtime))?;
        let mut plan = self.plan_for_target(found, runtime, &target, trace.lens, None)?;
        plan.take_back(undo.clone());
        assert_eq!(plan.undo, undo);
        self.snapshot(&plan)?;
        let bug = Bug {
            target: Some(target),
            runtime: Some(runtime),
            claim: Some(claim),
            finder,
            undo,
            ..Bug::default()
        };
        assert!(bug.undo.is_some());
        let id = self.add_bug(&bug)?;
        Ok(json!(Bug { id, ..bug }))
    }

    pub(crate) fn look_again(&self, state: &mut State, id: u64) -> Result<()> {
        let missed = self.trace(id)?.context("missing trace")?;
        assert_eq!(missed.outcome, Some(Outcome::Interrupted));
        assert!(missed.run.bug.is_none());
        assert!(id <= state.sequence);
        let place = (&missed.run.target, missed.lens);
        let misses = self.traces(HISTORY_MAX as u64)?;
        let misses = misses.iter().filter(|run| {
            run.outcome == Some(Outcome::Interrupted)
                && run.fingerprint.is_none()
                && (&run.run.target, run.lens) == place
        });
        if misses.count() <= FREE_MISSES_MAX && !missed.run.target.is_empty() {
            state.put_back(missed.lens.unwrap_or_default(), &missed.run.target);
        }
        Ok(())
    }
}
