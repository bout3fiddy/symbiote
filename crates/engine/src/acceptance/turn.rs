use super::*;
use std::cmp::Reverse;
use symbiote_core::accept::{Next, Open, due, is_held, may_rerun_main, rest_ms, turns};

const APPROVALS: &str = "SELECT record FROM line WHERE kind = 'approval' AND state <> 'done'
    AND run = coalesce(?1, run) ORDER BY id";
const RED: &str = "SELECT json_quote(id) FROM run WHERE record ->> '$.delivery.is_red'
    ORDER BY id DESC LIMIT 1";
const WAKE: &str = "UPDATE line SET after_ms = 0
    WHERE kind = 'approval' AND state = 'waiting' AND body ->> '$.policy' IS NOT NULL";

pub(super) struct Claimed {
    pub(super) id: u64,
    pub(super) policy: Policy,
    pub(super) job: Approval,
    pub(super) row: Row,
}

pub(super) enum Step {
    Ended(Value),
    Rests(Next, Gate),
    Reruns,
}

pub(super) struct Main {
    is_red: bool,
    pub(super) merged: Vec<Row>,
}

fn open_approvals(db: &Connection, run: Option<u64>) -> Result<Vec<Row>> {
    assert_ne!(run, Some(0));
    let open = rows::<Row>(db, APPROVALS, [run])?;
    for row in &open {
        row.approval()?.validate(row.run.context("missing run")?)?;
    }
    let merged = open.iter().filter(|row| row.merged_nr().is_some()).count();
    ensure!(merged <= UNSETTLED_MAX, "too many fixes left unchecked");
    assert!(open.is_sorted_by_key(|row| row.id));
    assert!(open.iter().all(|row| row.state != Progress::Done));
    Ok(open)
}

fn in_turn(open: &[Row]) -> Vec<Open> {
    let fix = |row: &Row| {
        let job = row.approval().ok().filter(|job| job.policy.is_some())?;
        Some(Open {
            id: row.id,
            place: job.phase.place(job.merged_nr),
            is_taken: row.state == Progress::Taken,
            after_ms: row.after_ms,
        })
    };
    let fixes: Vec<_> = open.iter().filter_map(fix).collect();
    assert!(fixes.len() <= open.len());
    assert!(fixes.is_sorted_by_key(|fix| fix.id));
    fixes
}

pub(crate) fn approval(db: &Connection, run: u64) -> Result<Option<Row>> {
    let mut open = open_approvals(db, Some(run))?;
    assert!(open.len() <= 1, "one run is approved twice");
    assert!(open.iter().all(|row| row.run == Some(run)));
    Ok(open.pop())
}

impl Row {
    pub fn approval(&self) -> Result<&Approval> {
        assert!(self.id > 0);
        assert_eq!(self.state == Progress::Done, self.outcome.is_some());
        match &self.body {
            Body::Approval(approval) => Ok(approval),
            _ => bail!("row {} is no approval", self.id),
        }
    }

    pub fn is_delivered(&self) -> bool {
        let is_delivered = self.approval().is_ok_and(|job| job.policy.is_some());
        assert!(!is_delivered || self.run.is_some());
        is_delivered
    }

    pub fn merged_nr(&self) -> Option<u32> {
        let nr = self.approval().ok().and_then(|job| job.merged_nr);
        assert_ne!(nr, Some(0));
        assert!(nr.is_none() || self.is_delivered());
        nr
    }
}

impl Main {
    pub(super) fn read(db: &Connection) -> Result<Self> {
        let mut merged = open_approvals(db, None)?;
        merged.retain(|row| row.merged_nr().is_some());
        merged.sort_by_key(|row| Reverse(row.merged_nr()));
        assert!(merged.len() <= UNSETTLED_MAX);
        assert!(merged.iter().all(|row| row.outcome.is_none()));
        let newest_first = |one: &Row, next: &Row| one.merged_nr() > next.merged_nr();
        ensure!(merged.is_sorted_by(newest_first), "two merges at one place");
        Ok(Self {
            is_red: !rows::<u64>(db, RED, [])?.is_empty(),
            merged,
        })
    }

    pub(super) fn next_nr(&self) -> u32 {
        let nr = self.merged.first().and_then(Row::merged_nr).unwrap_or(0) + 1;
        assert!(nr > 0);
        assert!(self.merged.iter().all(|row| row.merged_nr() < Some(nr)));
        nr
    }

    pub(super) fn is_held(&self) -> bool {
        assert!(self.merged.len() <= UNSETTLED_MAX);
        is_held(self.is_red, self.merged.len())
    }

    pub(super) fn gate(&self, policy: &Policy, at: &str, remote: &mut impl Remote) -> Result<Gate> {
        assert!(sha(at));
        assert!(!policy.branch.starts_with("symbiote/"));
        let gate = remote.checks(policy, &policy.branch, at)?;
        let may_rerun = may_rerun_main(gate, self.merged.len(), false);
        let is_again = may_rerun && remote.rerun(policy, &policy.branch, at)?;
        assert!(!is_again || self.merged.is_empty());
        Ok(if is_again { Gate::Running } else { gate })
    }

    pub(super) fn trusts(&self, fix: &Claimed, remote: &mut impl Remote) -> Result<bool> {
        assert!(!fix.job.is_merged());
        let newest = self.merged.first().map(Row::approval).transpose()?;
        assert!(newest.is_none_or(Approval::is_merged));
        let is_ours = newest.and_then(|last| last.phase.sha()) == Some(&fix.job.base);
        let gate = self.gate(&fix.policy, &fix.job.base, remote)?;
        Ok(gate == Gate::Passed || gate != Gate::Failed && is_ours)
    }
}

impl Claimed {
    pub(super) fn changed(&self) -> Row {
        assert_eq!(self.row.run, Some(self.id));
        assert_eq!(self.job.policy.as_ref(), Some(&self.policy));
        Row {
            body: Body::Approval(Box::new(self.job.clone())),
            ..self.row.clone()
        }
    }

    pub(super) fn save(
        &mut self,
        repo: &Repo,
        also: impl FnOnce(&Saving<'_>) -> Result<()>,
    ) -> Result<()> {
        let row = self.changed();
        assert_eq!(row.state, Progress::Taken);
        repo.change(|db| {
            line::write(db, &row, None)?;
            also(db)
        })?;
        self.row = row;
        assert!(self.row.outcome.is_none());
        Ok(())
    }
}

impl Repo {
    pub fn approvals(&self) -> Result<Vec<Row>> {
        let db = self.store().saved()?;
        let open = db.map_or(Ok(vec![]), |db| open_approvals(&db, None))?;
        assert!(open.len() <= OPEN_MAX as usize);
        assert!(open.iter().all(|row| row.outcome.is_none()));
        Ok(open)
    }

    pub fn deliveries(&self) -> Result<Vec<Row>> {
        let mut open = self.approvals()?;
        open.retain(Row::is_delivered);
        assert!(open.iter().all(|row| row.run.is_some()));
        assert!(open.is_sorted_by_key(|row| row.id));
        Ok(open)
    }

    pub fn due_delivery(&self, now_ms: u64) -> Result<Option<u64>> {
        let open = self.deliveries()?;
        let due = due(&in_turn(&open), now_ms);
        let next = open.iter().find(|row| Some(row.id) == due);
        assert_eq!(next.is_some(), due.is_some());
        assert!(next.is_none_or(|row| row.after_ms <= now_ms));
        Ok(next.and_then(|row| row.run))
    }

    pub fn red_main(&self) -> Result<Option<u64>> {
        let red: Vec<u64> = self.read(RED, [])?;
        assert!(red.len() <= 1);
        assert_ne!(red.first(), Some(&0));
        Ok(red.first().copied())
    }

    pub(super) fn claim(&self, run: &Ticket, now_ms: u64) -> Result<Claimed> {
        let known = approval(&self.store().open()?, run.id)?;
        let mut fresh = None;
        if !known.is_some_and(|row| row.is_delivered()) {
            let job = Approval::prepare(self, run, Some(self.binding()?))?;
            self.write_allowed(run.id, &job)?;
            fresh = Some(Body::Approval(Box::new(job)));
        }
        let row = self.change(|db| {
            let id = match (approval(db, run.id)?, &fresh) {
                (Some(row), _) => row.id,
                (None, Some(body)) => add(db, run, body.clone())?,
                (None, None) => bail!("the delivery has ended"),
            };
            let mut row = line::take(db, id, run.id, now_ms)?;
            if let Some(body) = fresh {
                row.body = body;
                line::write(db, &row, None)?;
            }
            let mut open = in_turn(&open_approvals(db, None)?);
            for fix in &mut open {
                fix.is_taken &= fix.id != row.id;
            }
            let is_next = turns(&open, now_ms).any(|fix| fix.id == row.id);
            ensure!(is_next, "another proposal is pending");
            Ok(row)
        })?;
        let job = row.approval()?.clone();
        assert_eq!(row.run, Some(run.id));
        assert!(row.state == Progress::Taken && row.takes > 0);
        Ok(Claimed {
            id: run.id,
            policy: job.policy.clone().context("missing policy")?,
            job,
            row,
        })
    }

    pub(super) fn give_back(&self, mut fix: Claimed, step: &Result<Step>) -> Result<Value> {
        let (next, gate) = match step {
            Ok(Step::Rests(next, gate)) => (Some(*next), *gate),
            Ok(_) => (Some(Next::Retry), Gate::Running),
            Err(_) => (None, Gate::Running),
        };
        if step.is_ok() {
            fix.row = fix.changed();
        }
        let saved = fix.row.approval()?;
        let place = saved.phase.place(saved.merged_nr);
        let after_ms = crate::now_ms()? + rest_ms(next, place);
        let after_ms = after_ms.max(saved.left.after_ms);
        assert!(after_ms > 0);
        assert!(!matches!(step, Ok(Step::Ended(_))));
        assert_eq!(fix.row.state, Progress::Taken);
        self.change(|db| line::write(db, &fix.row, Some(after_ms)))?;
        let is_again = matches!(step, Ok(Step::Reruns));
        Ok(json!({"id":fix.id,"pending":fix.job,"gate":gate,"rerun":is_again}))
    }

    pub fn wake_deliveries(&self) -> Result<()> {
        let woken = self.change(|db| Ok(db.execute(WAKE, [])?))?;
        assert!(woken <= OPEN_MAX as usize);
        Ok(())
    }

    pub(super) fn end(
        &self,
        ended: &[(Row, Receipt)],
        told: Option<&str>,
        passed: Vec<String>,
    ) -> Result<Value> {
        let (row, receipt) = ended.first().context("nothing ended")?;
        let id = row.run.context("missing run")?;
        assert!(ended.len() <= UNSETTLED_MAX);
        assert!(told.is_none() || ended.len() == 1);
        assert!(ended[1..].iter().all(|(_, old)| old.merged.is_some()));
        assert!(ended[1..].iter().all(|(_, old)| !old.is_red));
        assert!(ended.iter().all(|(row, _)| row.outcome.is_none()));
        self.change(|db| {
            for (row, receipt) in ended.iter().rev() {
                ensure!(line::row(db, row.id)? == *row, "the delivery went on");
                let run = row.run.context("missing run")?;
                journal::close_late(db, run)?;
                match row.state {
                    Progress::Taken => line::done(db, row, receipt.outcome)?,
                    _ => line::withdraw(db, row.id, receipt.outcome)?,
                }
                close(db, run, receipt)?;
            }
            journal::flaked(db, id, passed)?;
            told.map_or(Ok(()), |told| journal::explain(db, id, told))
        })?;
        Ok(json!({"id":id,"outcome":receipt.outcome,"delivery":receipt}))
    }

    pub(crate) fn take_back(&self, db: &Saving<'_>, mut fix: Row) -> Result<()> {
        let id = fix.run.context("missing run")?;
        let is_cut_off = journal::close_late(db, id)?;
        if fix.state != Progress::Taken {
            return Ok(());
        }
        let is_local = !fix.is_delivered();
        assert!(fix.takes > 0);
        assert!(!is_local || !is_cut_off, "checked what an agent has");
        let commit = &fix.approval()?.commit;
        if is_local
            && self
                .git(&["merge-base", "--is-ancestor", commit, "HEAD"])
                .is_ok()
        {
            return self.landed(db, &fix).map(drop);
        }
        if let Body::Approval(job) = &mut fix.body
            && is_cut_off
        {
            job.left = job.left.cut_off(CutOff::Killed);
        }
        assert!(fix.outcome.is_none());
        line::write(db, &fix, Some(0))
    }
}
