use super::*;
use crate::journal::STAGES_MAX;
use crate::state::{
    HISTORY_MAX, PROVEN_ATTEMPT, PROVEN_ATTEMPTS_MAX, PROVEN_FAILURE_BYTES_MAX, ProvenBug, Record,
};
use symbiote_core::Feedback;

const RECHECK_STAGES_MAX: usize = 3;
const _: () = assert!(RECHECK_STAGES_MAX < STAGES_MAX);

impl State {
    pub(crate) fn parked(&self) -> impl DoubleEndedIterator<Item = &Record> {
        self.recent.iter().filter(|record| {
            record.outcome == Outcome::Ready
                && record.ticket.proposal.is_some()
                && self
                    .deliveries()
                    .chain(&self.queue)
                    .all(|job| job.id != record.ticket.id)
        })
    }
}

impl Repo {
    pub fn unpark(&self) -> Result<Option<u64>> {
        let _lock = self.transaction(true)?;
        let mut state = self.state()?;
        let busy = state.delivery.is_some() || state.active.is_some() || state.suspended.is_some();
        if busy || state.parked().next().is_none() || !self.automatic()? {
            return Ok(None);
        }
        assert!(state.queue.is_empty());
        let head = self.base()?.head;
        assert!(sha(&head));
        let parked: Vec<u64> = state.parked().rev().map(|r| r.ticket.id).collect();
        for id in parked {
            let trace = self.trace(id)?.context("missing trace")?;
            let runtime = trace.runtime.context("missing runtime")?;
            let failing = state
                .baseline_entry(&format!("{head}:{runtime:?}"))
                .is_some_and(|entry| entry.unparsed || !entry.failures.is_empty());
            if failing
                || trace.feedback == Some(Feedback::FalsePositive)
                || trace.prior_attempts.len() + RECHECK_STAGES_MAX > STAGES_MAX
            {
                continue;
            }
            if self.discover(Some(runtime))?.guidance.proposals_only {
                return Ok(None);
            }
            state.delivery = Some(Delivery::prepare(self, &trace.run, self.binding()?)?);
            self.save(&state)?;
            assert!(state.parked().all(|record| record.ticket.id != id));
            return Ok(Some(id));
        }
        Ok(None)
    }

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
        state.suspended = None;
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
        let closed = self.end_job(state, job, run.clone(), Outcome::Stale, gate)?;
        self.explain(state, &run, reason)?;
        Ok(closed)
    }

    pub(super) fn explain(&self, state: &mut State, run: &Ticket, reason: &str) -> Result<()> {
        assert!(!reason.is_empty());
        assert!(state.deliveries().all(|job| job.id != run.id));
        assert!(state.proven.iter().filter(|b| b.id == run.id).count() <= 1);
        let reason = Some(crate::round::clipped(reason, PROVEN_FAILURE_BYTES_MAX));
        if let Some(bug) = state.proven.iter_mut().find(|bug| bug.id == run.id) {
            bug.last_failure.clone_from(&reason);
        }
        self.update_trace(run, |trace| {
            let last = trace.stages.last_mut().context("missing stage")?;
            last.meter.summary = reason;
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
        if trace.hunting() {
            return Ok(());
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
        });
        assert!(state.proven.iter().any(|bug| bug.id == run.id));
        Ok(())
    }
}
