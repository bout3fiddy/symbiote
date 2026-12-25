use super::*;
use crate::line::{AGENT, Body, Bug, Draft};
use crate::state::{REASON_BYTES_MAX, Undo};
use symbiote_core::clipped;

impl Repo {
    pub fn resume<R: Remote>(&self, open: impl FnOnce() -> Result<R>) -> Result<Option<u64>> {
        let Some(id) = self.red_main()? else {
            return Ok(None);
        };
        assert!(id > 0);
        let main = Main::read(&self.store().open()?)?;
        let policy = self.binding()?;
        let mut remote = open()?;
        let head = remote.current(&policy)?;
        ensure!(sha(&head), "invalid default branch head");
        if main.gate(&policy, &head, &mut remote)? != Gate::Passed {
            return Ok(None);
        }
        self.change(|db| {
            journal::update(db, id, |trace| {
                let landed = trace.delivery.as_mut().context("missing delivery")?;
                assert!(landed.merged.is_some());
                landed.is_red = false;
                Ok(())
            })
        })?;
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
        let sql = "SELECT proof -> '$.candidate.edit.test' FROM run
            WHERE id = ?1 AND proof ->> '$.candidate.edit.test' IS NOT NULL";
        let has_test = !self.read::<String>(sql, [id])?.is_empty();
        match (&*why, &plan.kept_test) {
            ("", _) if has_test => bail!("run {id} brought its own test"),
            ("", Err(why)) => bail!("no test can be added to run {id}: {why}"),
            _ => {}
        }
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
