use super::*;
use crate::bugs;
use crate::line::{AGENT, Bug};
use crate::state::{REASON_BYTES_MAX, Undo};
use symbiote_core::{Feedback, clipped};

const OTHERS: &str = "SELECT json_quote(other.id) FROM line JOIN line AS other
    ON other.kind = 'bug' AND other.state <> 'done' AND other.id <> line.id
        AND other.body ->> '$.update.package' = line.body ->> '$.update.package'
        AND other.body ->> '$.update.to' = line.body ->> '$.update.to'
    WHERE line.id = ?1";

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
            Body::Bug(_) => self.refuse_bug(&row, why, open)?,
            Body::Proof(_) => {
                self.refuse_bug(&self.row(row.parent.context("no bug")?)?, why, open)?;
            }
            Body::Fix(_) | Body::Approval(_) => self.refuse_fix(&row, why, open)?,
            _ => {
                let end = (Outcome::Declined, why);
                self.change(|db| line::refuse(db, id, end, is_source_wrong).map(drop))?;
            }
        }
        let mut above = self.above(id)?.into_iter();
        if let Some(bug) = above.find(|row| matches!(row.body, Body::Bug(_)))
            && let Some(other) = self.read::<u64>(OTHERS, [bug.id])?.pop()
        {
            bail!("it is refused, but row {other} would do the same, so refuse that one too")
        }
        self.row(id)
    }

    fn refuse_bug<R: Remote>(
        &self,
        bug: &Row,
        why: &str,
        open: impl FnOnce() -> Result<R>,
    ) -> Result<()> {
        assert!(!why.is_empty());
        let mut above = self.above(bug.id)?.into_iter();
        if bug.outcome == Some(Outcome::Disputed)
            && let Some(rule) = above.find(|row| matches!(row.body, Body::Invariant(_)))
        {
            bail!("its rule is in dispute, so refuse row {} instead", rule.id)
        }
        let db = self.store().open()?;
        let runs = bugs::runs_on(&db, bug.id)?;
        let last = runs.iter().rfind(|run| run.fingerprint.is_some());
        let run = last.map(|last| last.run.id);
        if let Some(run) = run
            && let Some(fix) = approval(&db, run)?
        {
            self.turn_down(fix, Outcome::Declined, why, open)?;
        }
        self.change(|db| {
            if let Some(run) = run {
                journal::refuse(db, run, Feedback::FalsePositive, why)?;
                bugs::settle(db, bug.id, run)?;
            }
            let now = line::row(db, bug.id)?;
            let is_kept = now.outcome == Some(Outcome::Landed) || now.bug()?.update.is_none();
            match now.state {
                Progress::Done if is_kept => Ok(()),
                Progress::Waiting => bugs::withdraw(db, bug.id, Outcome::Declined),
                Progress::Done | Progress::Taken => {
                    line::drop_bug(db, bug.id, None, Outcome::Declined)
                }
            }
        })
    }

    fn refuse_fix<R: Remote>(
        &self,
        row: &Row,
        why: &str,
        open: impl FnOnce() -> Result<R>,
    ) -> Result<()> {
        assert!(!why.is_empty());
        assert!(matches!(row.body, Body::Fix(_) | Body::Approval(_)));
        let Some(run) = row.run else {
            let dropped = self.change(|db| line::withdraw(db, row.id, Outcome::Declined));
            return dropped.context("it has ended already");
        };
        let trace = self.trace(run)?.context("unknown run")?;
        assert_eq!(trace.run.id, run);
        let fix = approval(&self.store().open()?, run)?;
        let is_open = |end: &Outcome| matches!(end, Outcome::Ready | Outcome::Landed);
        let end = row.outcome.filter(|end| !is_open(end));
        match (end.or(trace.outcome), fix) {
            (Some(Outcome::Ready), Some(fix)) => self.turn_down(fix, Outcome::Rejected, why, open),
            (Some(Outcome::Landed | Outcome::Declined), _) => {
                self.change(|db| journal::refuse(db, run, Feedback::Regressed, why))
            }
            (None, _) => bail!("it is still under review, refuse it once it waits to be merged"),
            (Some(end), _) => bail!("it has ended as {} already", json!(end)),
        }
    }

    fn turn_down<R: Remote>(
        &self,
        fix: Row,
        outcome: Outcome,
        why: &str,
        open: impl FnOnce() -> Result<R>,
    ) -> Result<()> {
        assert!(matches!(outcome, Outcome::Rejected | Outcome::Declined));
        let carrier = self.deliveries()?.into_iter().find(|row| {
            row.approval()
                .is_ok_and(|job| job.riders().iter().any(|r| r.row == fix.id))
        });
        let owner = carrier.as_ref().unwrap_or(&fix);
        let branch = owner.approval()?;
        ensure!(
            !matches!(branch.phase, Phase::Monitoring(_) | Phase::Merging(_)),
            "it is being merged, try again soon"
        );
        assert!(branch.phase.sha().is_none() || branch.policy.is_some());
        let mut remote = match (branch.phase.sha(), &branch.refused) {
            (Some(_), _) => Some(open()?),
            (_, Some(_)) => open().ok(),
            _ => None,
        };
        let latest = self.row(owner.id)?;
        ensure!(
            latest.outcome.is_none() && latest.approval()? == branch,
            "the delivery went on"
        );
        let clear_first = carrier.is_none() && branch.phase.sha().is_some();
        if clear_first && let Some(remote) = remote.as_mut() {
            branch.clear_branch(remote)?;
        }
        let job = fix.approval()?;
        let latest = self.row(fix.id)?;
        ensure!(
            latest.outcome.is_none() && latest.approval()? == job,
            "the delivery went on"
        );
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
            shared: false,
            is_sent_back: false,
        };
        self.end(&[(latest, receipt)], Some(why), vec![])?;
        if !clear_first && let Some(remote) = remote.as_mut() {
            let _ = branch.clear_branch(remote);
        }
        Ok(())
    }

    pub fn redo(&self, id: u64) -> Result<Row> {
        assert!(id > 0);
        self.refresh()?;
        let trace = self.trace(id)?.context("unknown run")?;
        let is_merged = trace.outcome == Some(Outcome::Landed);
        ensure!(is_merged, "run {id} merged no fix");
        let own = trace.run.bug.map(|bug| self.row(bug)).transpose()?;
        let own = own.map(|row| row.bug().cloned()).transpose()?;
        let is_update = own.as_ref().is_some_and(|bug| bug.update.is_some());
        ensure!(!is_update, "run {id} merged an update, which is not redone");
        let finder = own.and_then(|bug| bug.finder);
        let finder = finder.or(trace.finders().next().cloned());
        let commit = trace.run.proposal.context("missing proposal")?.commit;
        let undo = Some(Undo { commit });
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
        ensure!(!has_test, "run {id} brought its own test");
        if let Err(why) = &plan.kept_test {
            bail!("no test can be added to run {id}: {why}")
        }
        self.snapshot(&plan)?;
        let words = claim.title.clone();
        let bug = Bug {
            target: Some(target),
            runtime: Some(runtime),
            claim: Some(claim),
            finder,
            undo,
            ..Bug::default()
        };
        assert!(bug.undo.is_some());
        let id = self.add_row(&Draft {
            parent: trace.run.bug,
            words,
            body: Body::Bug(bug),
            added_by: AGENT.into(),
            run: None,
        })?;
        self.row(id)
    }
}
