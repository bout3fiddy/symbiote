use super::*;
use crate::bugs;
use crate::line::{AGENT, Bug};
use crate::state::{REASON_BYTES_MAX, Undo};
use symbiote_core::{Feedback, clipped};

impl Repo {
    pub fn refuse<R: Remote>(
        &self,
        id: u64,
        (why, is_source_wrong): (&str, bool),
        open: impl FnOnce() -> Result<R>,
    ) -> Result<Row> {
        assert!(id > 0);
        let row = self.row(id)?;
        assert_eq!(row.id, id);
        let why = clipped(why.trim(), REASON_BYTES_MAX);
        ensure!(!why.is_empty(), "say what is wrong with it");
        let has_source = matches!(row.body, Body::Invariant(_));
        ensure!(has_source || !is_source_wrong, "row {id} has no source");
        match row.body {
            Body::Project(_) => bail!("row {id} is a document, correct it instead"),
            Body::Files(_) => self.change(|db| line::refuse_files(db, &row))?,
            Body::Bug(_) => self.refuse_bug(id, why, open)?,
            Body::Proof(_) => self.refuse_bug(row.parent.context("no bug")?, why, open)?,
            Body::Fix(_) | Body::Approval(_) => return self.refuse_fix(&row, why, open),
            _ => {
                let end = (Outcome::Declined, why);
                self.change(|db| line::refuse(db, id, end, is_source_wrong).map(drop))?;
            }
        }
        self.row(id)
    }

    fn refuse_bug<R: Remote>(
        &self,
        bug: u64,
        why: &str,
        open: impl FnOnce() -> Result<R>,
    ) -> Result<()> {
        assert!(!why.is_empty());
        let db = self.store().open()?;
        let runs = bugs::runs_on(&db, bug)?;
        let last = runs.iter().rfind(|run| run.fingerprint.is_some());
        let last = last.context("nobody has tried to prove it yet")?;
        let run = last.run.id;
        assert_eq!(last.run.bug, Some(bug));
        if let Some(fix) = approval(&db, run)? {
            self.turn_down(fix, Outcome::Declined, why, open)?;
        }
        self.change(|db| {
            journal::refuse(db, run, Feedback::FalsePositive, why)?;
            bugs::settle(db, bug, run)?;
            match line::row(db, bug)?.state {
                Progress::Done => Ok(()),
                Progress::Waiting => line::withdraw(db, bug, Outcome::Declined),
                Progress::Taken => bail!("a model works on it, try again soon"),
            }
        })
    }

    fn refuse_fix<R: Remote>(
        &self,
        row: &Row,
        why: &str,
        open: impl FnOnce() -> Result<R>,
    ) -> Result<Row> {
        assert!(!why.is_empty());
        assert!(matches!(row.body, Body::Fix(_) | Body::Approval(_)));
        let run = row.run.context("no model has looked at it yet")?;
        let trace = self.trace(run)?.context("unknown run")?;
        let fix = approval(&self.store().open()?, run)?;
        let is_open = |end: &Outcome| matches!(end, Outcome::Ready | Outcome::Landed);
        let end = row.outcome.filter(|end| !is_open(end));
        match (end.or(trace.outcome), fix) {
            (Some(Outcome::Ready), Some(fix)) => {
                self.turn_down(fix, Outcome::Rejected, why, open)?;
            }
            (Some(Outcome::Landed), _) => {
                let bug = self.redo(run, Some(why))?;
                self.change(|db| journal::refuse(db, run, Feedback::Regressed, why))?;
                return Ok(bug);
            }
            (None, _) => bail!("it is still under review, refuse it once it waits to be merged"),
            (Some(end), _) => bail!("it has ended as {} already", json!(end)),
        }
        self.row(row.id)
    }

    fn turn_down<R: Remote>(
        &self,
        fix: Row,
        outcome: Outcome,
        why: &str,
        open: impl FnOnce() -> Result<R>,
    ) -> Result<()> {
        assert!(matches!(outcome, Outcome::Rejected | Outcome::Declined));
        let is_sent = |fix: &Row| fix.approval().map(|job| job.phase.sha().is_some());
        let remote = is_sent(&fix)?.then(open).transpose()?;
        let fix = self.row(fix.id)?;
        let is_same = fix.outcome.is_none() && (remote.is_some() || !is_sent(&fix)?);
        let job = fix.approval()?.clone();
        ensure!(
            is_same && !matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_)),
            "it is being merged, try again soon"
        );
        assert!(job.phase.sha().is_none() || job.policy.is_some());
        let repository = self.root.display().to_string();
        let receipt = Receipt {
            repository: job
                .policy
                .as_ref()
                .map_or(repository, |p| p.repository.clone()),
            merged: None,
            gate: Gate::Missing,
            own: None,
            before: None,
            outcome,
            note: Some(why.to_owned()),
        };
        self.end(&[(fix, receipt)], Some(why), vec![])?;
        if let (Some(mut remote), Some(policy)) = (remote, &job.policy) {
            let closed = remote.delete_branch(policy, &job.branch);
            closed.context("the fix is refused, but close its pull request by hand")?;
        }
        Ok(())
    }

    pub fn redo(&self, id: u64, why: Option<&str>) -> Result<Row> {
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
        let finder = self.finders(&trace)?.pop();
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
            hunt: None,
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
        self.row(id)
    }
}
