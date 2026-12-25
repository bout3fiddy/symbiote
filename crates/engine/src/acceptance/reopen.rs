use super::*;
use crate::line::{AGENT, Body, Bug, Draft};
use crate::state::{HISTORY_MAX, REASON_BYTES_MAX, Undo};
use symbiote_core::clipped;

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
        if state.main_gate(&policy, &head, &mut remote)? != Gate::Passed {
            return Ok(None);
        }
        state.release();
        self.save(&state)?;
        assert!(self.state()?.suspended.is_none());
        Ok(Some(id))
    }

    pub fn redo(&self, id: u64, why: Option<&str>) -> Result<Value> {
        assert!(id > 0);
        let _lock = self.transaction(true)?;
        self.refresh()?;
        let trace = self.trace(id)?.context("unknown run")?;
        let is_said = why.is_none_or(|why| !why.trim().is_empty());
        ensure!(is_said, "say what the next fix should do better");
        let why = clipped(why.unwrap_or_default().trim(), REASON_BYTES_MAX / 2).to_owned();
        ensure!(
            trace.outcome == Some(Outcome::Landed) && trace.run.undo.is_none(),
            "run {id} merged no fix that can be taken back"
        );
        let finder = trace.finders().last().cloned();
        let commit = trace.run.proposal.context("missing proposal")?.commit;
        let undo = Some(Undo {
            commit,
            why: why.clone(),
        });
        let runtime = trace.runtime.context("missing runtime")?;
        let claim = self.evidence(id)?.context("missing proof")?.claim;
        let target = trace.run.target;
        let found = self.discover(Some(runtime))?;
        let mut plan = self.plan_for_target(found, runtime, &target, trace.lens, None)?;
        plan.take_back(undo.clone());
        assert_eq!(plan.undo, undo);
        ensure!(
            !why.is_empty() || plan.kept_test.is_some(),
            "a fix gets its test only with retain_regression in the policy"
        );
        self.snapshot(&plan)?;
        let (parent, words) = match &*why {
            "" => (trace.run.bug, claim.title.clone()),
            _ => (None, why),
        };
        let bug = Bug {
            target: Some(target),
            runtime: Some(runtime),
            claim: Some(claim),
            finder,
            undo,
        };
        assert!(bug.undo.is_some());
        let id = self.add_row(&Draft {
            parent,
            words,
            body: Body::Bug(bug),
            added_by: AGENT.into(),
            run: None,
        })?;
        Ok(json!(self.row(id)?))
    }
}

impl State {
    pub(crate) fn look_again(&mut self, db: &Saving<'_>, id: u64) -> Result<()> {
        let missed = journal::trace(db, id)?.context("missing trace")?;
        assert_eq!(missed.outcome, Some(Outcome::Interrupted));
        assert!(missed.run.bug.is_none());
        assert!(id <= self.sequence);
        let place = (&missed.run.target, missed.lens);
        let misses = journal::traces(db, HISTORY_MAX as u64)?;
        let earlier = misses.iter().filter(|run| {
            run.run.id != id
                && run.outcome == Some(Outcome::Interrupted)
                && run.fingerprint.is_none()
                && (&run.run.target, run.lens) == place
        });
        if symbiote_core::is_free_miss(earlier.count()) {
            self.put_back(missed.lens.unwrap_or_default(), &missed.run.target);
        }
        Ok(())
    }
}
