use super::shared::rewrite;
use super::*;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::accept::{Next, Open, Place, Priority, due_in_order, position, rest_ms, turns};
use symbiote_core::{Severity, pile::LISTED_MAX};

const PARKED_MS: u64 = 300_000;
const APPROVALS: &str = "SELECT record FROM line WHERE kind = 'approval' AND state <> 'done'
    AND run = coalesce(?1, run) ORDER BY id";
const WAKE: &str = "UPDATE line SET after_ms = 0
    WHERE kind = 'approval' AND state = 'waiting' AND body ->> '$.policy' IS NOT NULL";

pub(super) struct Claimed {
    pub(super) id: u64,
    pub(super) policy: Policy,
    pub(super) job: Approval,
    pub(super) row: Row,
    pub(super) ahead: Option<Row>,
}

pub(super) enum Step {
    Ended(Value),
    Rests(Next, Gate),
    Reruns,
}

pub(super) struct Main {
    pub(super) merged: Vec<Row>,
}

pub(super) fn open_approvals(db: &Connection, run: Option<u64>) -> Result<Vec<Row>> {
    assert_ne!(run, Some(0));
    let open = rows::<Row>(db, APPROVALS, [run])?;
    for row in &open {
        row.approval()?.validate(row.run.context("missing run")?)?;
    }
    assert!(open.is_sorted_by_key(|row| row.id));
    assert!(open.iter().all(|row| row.state != Progress::Done));
    Ok(open)
}

fn in_turn(open: &[Row], own: Option<u64>) -> Vec<Open> {
    assert_ne!(own, Some(0));
    let held = carried(open);
    let is_apart = |row: &Row, job: &Approval| {
        row.state == Progress::Taken && job.proven_on.is_some() && own != Some(row.id)
    };
    let waiting = |on: &Member| {
        let at = open.binary_search_by_key(&on.row, |row| row.id).ok()?;
        let job = open[at].approval().ok()?;
        let checking = !job.is_merged() && job.blocked_ms.is_none();
        (checking && job.phase.sha() == Some(&on.sha)).then_some(on.row)
    };
    let fix = |row: &Row| {
        let job = row.approval().ok().filter(|job| job.policy.is_some())?;
        (!held.contains(&row.id)).then(|| Open {
            id: row.id,
            place: match (job.blocked_ms, job.on.as_ref().and_then(waiting)) {
                (Some(_), _) => Place::Parked,
                (_, Some(id)) if !job.is_merged() => Place::Following(id),
                _ if matches!(job.phase, Phase::Checking(_))
                    && job.proven_on.is_none()
                    && job.policy.as_ref().is_some_and(|p| !p.checks.is_empty()) =>
                {
                    if job.on.is_some() {
                        Place::Successor
                    } else {
                        Place::Checking
                    }
                }
                _ => job.phase.place(job.merged_nr),
            },
            priority: Priority::default(),
            retry: job.tries > 0 || job.batch.is_some() || job.blocked_ms.is_some(),
            is_taken: row.state == Progress::Taken,
            is_apart: is_apart(row, job),
            sent_ms: matches!(job.phase, Phase::Checking(_)).then_some(job.sent_ms),
            after_ms: row.after_ms,
        })
    };
    let fixes: Vec<_> = open.iter().filter_map(fix).collect();
    assert!(fixes.len() <= open.len());
    assert!(fixes.is_sorted_by_key(|fix| fix.id));
    fixes
}

pub(super) fn is_next(open: &[Row], id: u64, now_ms: u64) -> bool {
    let fixes = available(open, id, now_ms);
    turns(&fixes, now_ms).any(|fix| fix.id == id)
}

fn available(open: &[Row], id: u64, now_ms: u64) -> Vec<Open> {
    let mut fixes = in_turn(open, Some(id));
    assert!(open.iter().any(|row| row.id == id));
    assert!(now_ms > 0);
    for fix in fixes.iter_mut().filter(|fix| fix.id == id) {
        (fix.is_taken, fix.after_ms) = (false, 0);
    }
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
            Body::Approval(Approved::Made(approval)) => Ok(approval),
            _ => bail!("row {} is no approval", self.id),
        }
    }

    pub fn is_delivered(&self) -> bool {
        let is_delivered = self.approval().is_ok_and(|job| job.policy.is_some());
        assert!(!is_delivered || self.run.is_some());
        is_delivered
    }

    pub(crate) fn merged(&self) -> Option<&str> {
        let job = self.approval().ok().filter(|job| job.is_merged())?;
        assert!(self.is_delivered());
        assert!(job.phase.sha().is_some());
        job.phase.sha()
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
        assert!(merged.iter().all(|row| row.outcome.is_none()));
        let newest_first = |one: &Row, next: &Row| one.merged_nr() > next.merged_nr();
        ensure!(merged.is_sorted_by(newest_first), "two merges at one place");
        Ok(Self { merged })
    }

    pub(super) fn next_nr(&self) -> u32 {
        let nr = self.merged.first().and_then(Row::merged_nr).unwrap_or(0) + 1;
        assert!(nr > 0);
        assert!(self.merged.iter().all(|row| row.merged_nr() < Some(nr)));
        nr
    }

    pub(super) fn waits(
        &self,
        fix: &mut Claimed,
        remote: &mut impl Remote,
        current: &str,
        gate: Gate,
    ) -> Result<bool> {
        assert!(!fix.job.is_merged());
        let (policy, base) = (&fix.policy, fix.job.parent());
        assert_ne!(fix.job.phase.sha(), Some(&**base));
        if current != base {
            return Ok(gate != Gate::Passed);
        }
        let waits = match gate {
            Gate::Passed => false,
            Gate::Failed => true,
            Gate::Missing | Gate::Running => {
                !symbiote_core::accept::overdue(fix.job.sent_ms, crate::now_ms()?)
            }
        };
        if waits {
            fix.job.blocked_ms.get_or_insert(crate::now_ms()?);
            if self.merged.is_empty() && gate == Gate::Failed {
                remote.rerun(policy, current)?;
            }
        }
        Ok(waits)
    }
}

impl Claimed {
    pub(super) fn waiting(row: &Row) -> Result<Self> {
        assert_eq!(row.state, Progress::Waiting);
        assert!(row.outcome.is_none());
        let job = row.approval()?;
        Ok(Self {
            id: row.run.context("missing run")?,
            policy: job.policy.clone().context("missing policy")?,
            job: job.clone(),
            row: row.clone(),
            ahead: None,
        })
    }

    pub(super) fn changed(&self) -> Row {
        assert_eq!(self.row.run, Some(self.id));
        assert_eq!(self.job.policy.as_ref(), Some(&self.policy));
        Row {
            body: Body::Approval(Approved::Made(Box::new(self.job.clone()))),
            ..self.row.clone()
        }
    }

    pub(super) fn save(
        &mut self,
        repo: &Repo,
        also: impl FnOnce(&Saving<'_>) -> Result<()>,
    ) -> Result<()> {
        let row = self.changed();
        assert_ne!(row.state, Progress::Done);
        repo.change(|db| {
            if row.state == Progress::Taken {
                line::write(db, &row, None)?;
            } else {
                ensure!(line::row(db, row.id)? == self.row, "a rider went on");
                rewrite(db, row.id, &self.job)?;
            }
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

    pub(crate) fn merged_runs(&self, head: &str) -> Result<BTreeSet<u64>> {
        let mut rows = self.approvals()?;
        let count = rows.len();
        let is_in = |row: &&Row| row.merged().is_some_and(|commit| self.has(commit, head));
        let mut merged = BTreeSet::new();
        for row in rows.iter().filter(is_in) {
            merged.insert(row.id);
            merged.extend(row.approval()?.riders().iter().map(|rider| rider.row));
        }
        rows.retain(|row| merged.contains(&row.id));
        assert!(rows.iter().all(Row::is_delivered));
        assert!(rows.len() <= count);
        Ok(rows.into_iter().filter_map(|row| row.run).collect())
    }

    pub(crate) fn unseen_files(&self) -> Result<BTreeSet<String>> {
        let mut rows = self.approvals()?;
        rows.retain(|row| row.merged_nr().is_some());
        let mut files = BTreeSet::new();
        if rows.is_empty() {
            return Ok(files);
        }
        let seen = self.merged_runs(&self.base()?.head)?;
        rows.retain(|row| row.run.is_some_and(|run| !seen.contains(&run)));
        for run in rows.iter().filter_map(|row| row.run) {
            files.extend(self.trace(run)?.context("missing trace")?.changed);
        }
        assert!(files.iter().all(|path| !path.is_empty()));
        assert!(!rows.is_empty() || files.is_empty());
        Ok(files)
    }

    pub fn deliveries(&self) -> Result<Vec<Row>> {
        let mut open = self.approvals()?;
        open.retain(Row::is_delivered);
        assert!(open.iter().all(|row| row.run.is_some()));
        assert!(open.is_sorted_by_key(|row| row.id));
        Ok(open)
    }

    pub(super) fn delivery_order(
        db: &Connection,
        now_ms: u64,
    ) -> Result<impl Fn(u64) -> Priority + use<>> {
        let sql = "WITH open AS (SELECT id, run, added_ms FROM line
                WHERE kind = 'approval' AND state <> 'done'),
            members(id, member, approved) AS (
                SELECT id, run, added_ms FROM open UNION ALL
                SELECT a.id, part.value ->> '$.run', a.added_ms
                FROM open a JOIN run r ON r.id = a.run,
                    json_each(coalesce(r.proof -> '$.candidate.proof.rest',
                                       r.proof -> '$.proof.rest')) part)
            SELECT json_array(m.id, coalesce(b.harm,
                r.proof ->> '$.candidate.proof.claim.severity', 'medium'),
                coalesce(b.added_ms, m.approved))
            FROM members m JOIN run r ON r.id = m.member
            LEFT JOIN line b ON b.id = r.record ->> '$.run.bug'";
        let starts = if db.table_exists(None, "delivery_starts")? {
            db.query_row("SELECT starts FROM delivery_starts", [], |row| row.get(0))?
        } else {
            0
        };
        let bugs = rows::<(u64, Severity, u64)>(db, sql, [])?;
        assert!(bugs.len() <= OPEN_MAX as usize * LISTED_MAX);
        let mut order = BTreeMap::<u64, Priority>::new();
        for (id, harm, since) in bugs {
            let at = Priority::new(harm, since, starts, now_ms);
            let best = order.entry(id).or_insert(at);
            *best = (*best).min(at);
        }
        assert!(order.len() <= OPEN_MAX as usize);
        Ok(move |id| order.get(&id).copied().unwrap_or_default())
    }

    fn prioritize(db: &Connection, open: &[Row], fixes: &mut [Open], now_ms: u64) -> Result<()> {
        assert!(fixes.len() <= open.len());
        let order = Self::delivery_order(db, now_ms)?;
        for fix in fixes {
            let at = open
                .binary_search_by_key(&fix.id, |row| row.id)
                .expect("open fix");
            let job = open[at].approval()?;
            assert!(job.policy.is_some());
            let ranks = job.riders().iter().map(|rider| order(rider.row));
            fix.priority = ranks.fold(order(fix.id), Priority::min);
        }
        Ok(())
    }

    pub fn due_delivery(&self, now_ms: u64, is_out: &impl Fn(&u64) -> bool) -> Result<Option<u64>> {
        self.sending(&self.deliveries()?, now_ms, is_out, &mut Default::default())
    }

    pub(super) fn sending(
        &self,
        open: &[Row],
        now_ms: u64,
        is_out: &impl Fn(&u64) -> bool,
        changes: &mut rebase::Changes,
    ) -> Result<Option<u64>> {
        let mut fixes = in_turn(open, None);
        let is_held = |row: &&Row| row.run.as_ref().is_some_and(is_out);
        let held: BTreeSet<_> = open.iter().filter(is_held).map(|row| row.id).collect();
        if fixes.len() > 1 {
            Self::prioritize(&self.store().open()?, open, &mut fixes, now_ms)?;
        }
        for fix in &mut fixes {
            fix.is_taken |= held.contains(&fix.id);
        }
        let due = due_in_order(&fixes, now_ms);
        let Some(first) = due.first() else {
            return Ok(None);
        };
        let row = |id| &open[open.binary_search_by_key(&id, |r| r.id).expect("open fix")];
        let mut next = row(first.id);
        assert!(next.after_ms <= now_ms && !held.contains(&next.id));
        let peers = due.iter().take_while(|f| {
            f.place == Place::InLine
                && f.retry == first.retry
                && f.priority.harm == first.priority.harm
        });
        if peers.clone().nth(1).is_some() {
            let now = crate::now_ms()?;
            for fix in peers {
                let one = row(fix.id);
                let job = one.approval()?;
                if job.proven_on.is_none()
                    || !job.can_recheck_early(now)
                    || !matches!(self.recheck_of(job, None, changes), Ok(Some(_)))
                {
                    next = one;
                    break;
                }
            }
        }
        assert!(next.run.is_some());
        Ok(next.run)
    }

    fn ahead(db: &Saving<'_>, row: &Row, now_ms: u64) -> Result<Option<Row>> {
        let open = open_approvals(db, None)?;
        let mut fixes = available(&open, row.id, now_ms);
        let fresh = row.approval()?.phase == Phase::Preparing;
        if fresh {
            Self::prioritize(db, &open, &mut fixes, now_ms)?;
        }
        let allowed = turns(&fixes, now_ms).find(|fix| fix.id == row.id);
        let selected = allowed.context("another proposal is pending")?;
        if !fresh || selected.priority.harm.0 == Severity::Critical {
            return Ok(None);
        }
        let head = position(&fixes, now_ms);
        assert_ne!(head, Some(row.id));
        if !selected.retry && fixes.iter().any(|fix| Some(fix.id) == head && fix.retry) {
            return Ok(None);
        }
        Ok(open.into_iter().find(|row| Some(row.id) == head))
    }

    pub(super) fn claim(&self, run: &Ticket, now_ms: u64, check: Option<&Row>) -> Result<Claimed> {
        let until_ms = check.map_or(now_ms, |row| now_ms.max(row.after_ms));
        let known = approval(&self.store().open()?, run.id)?;
        let mut fresh = None;
        if check.is_none() && !known.is_some_and(|row| row.is_delivered()) {
            let job = Approval::prepare(self, run, Some(self.binding()?))?;
            self.write_allowed(run.id, &job)?;
            fresh = Some(Body::Approval(Approved::Made(Box::new(job))));
        }
        let (row, policy, ahead) = self.change(|db| {
            let id = match (approval(db, run.id)?, &fresh) {
                (Some(row), _) if check.is_none_or(|old| *old == row) => row.id,
                (Some(_), _) => bail!("delivery went on"),
                (None, Some(body)) => add(db, run, body.clone())?,
                (None, None) => bail!("the delivery has ended"),
            };
            let mut row = line::take(db, id, run.id, until_ms)?;
            if let Some(body) = fresh {
                row.body = body;
                line::write(db, &row, None)?;
            }
            let ahead = if check.is_some() {
                let held = carried(&open_approvals(db, None)?);
                ensure!(!held.contains(&id), "already riding");
                None
            } else {
                Self::ahead(db, &row, now_ms)?
            };
            let job = row.approval()?;
            let is_sent = matches!(job.phase, Phase::Merging(_) | Phase::Monitoring(_));
            let policy = match is_sent {
                true => job.policy.clone(),
                false => Some(self.binding()?),
            };
            ensure!(check.is_none() || job.policy == policy, "policy changed");
            Ok((row, policy, ahead))
        })?;
        let mut job = row.approval()?.clone();
        if job.policy != policy {
            (job.policy, job.verified_tree) = (policy, None);
        }
        assert_eq!(row.run, Some(run.id));
        assert!(row.state == Progress::Taken && row.takes > 0);
        Ok(Claimed {
            id: run.id,
            ahead,
            policy: job.policy.clone().context("missing policy")?,
            job,
            row,
        })
    }

    pub(super) fn give_back(&self, mut fix: Claimed, step: &Result<Step>) -> Result<Value> {
        let done = match step {
            Ok(Step::Rests(next, gate)) => Some((*next, *gate)),
            Ok(_) => Some((Next::Retry, Gate::Running)),
            Err(_) => None,
        };
        let gate = done.map_or(Gate::Running, |(_, gate)| gate);
        assert_eq!(done.is_none(), step.is_err());
        if step.is_ok() {
            fix.row = fix.changed();
        }
        let now = crate::now_ms()?;
        let again = matches!(step, Ok(Step::Reruns)) && fix.job.batch.is_some();
        let after_ms = if again {
            now
        } else if fix.job.blocked_ms.is_some() && done == Some((Next::Wait, Gate::Failed)) {
            now + PARKED_MS
        } else {
            now + rest_ms(done)
        };
        let after_ms = after_ms.max(fix.row.approval()?.left.after_ms);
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
        assert!(told.is_none() || ended.len() == 1);
        assert!(ended.len() <= OPEN_MAX as usize);
        assert!(ended.iter().all(|(row, _)| row.outcome.is_none()));
        self.change(|db| {
            let mut others = open_approvals(db, None)?;
            others.retain(|row| ended.iter().all(|(old, _)| old.id != row.id));
            for lead in &others {
                let mut job = lead.approval()?.clone();
                let has_ended = |held: &Member| ended.iter().any(|(row, _)| row.id == held.row);
                if job.riders().iter().any(has_ended) {
                    ensure!(
                        lead.state == Progress::Waiting,
                        "it is being checked with others"
                    );
                    let is_sent = matches!(job.phase, Phase::Merging(_) | Phase::Monitoring(_));
                    ensure!(!is_sent, "it is being merged, try again soon");
                    job.unpublish();
                    rewrite(db, lead.id, &job)?;
                }
            }
            for (row, receipt) in ended.iter().rev() {
                ensure!(line::row(db, row.id)? == *row, "the delivery went on");
                let run = row.run.context("missing run")?;
                journal::close_late(db, run)?;
                match row.state {
                    Progress::Taken => line::done(db, row, receipt.outcome)?,
                    _ => line::withdraw(db, row.id, receipt.outcome)?,
                }
                close(db, row, receipt)?;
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
        if is_local && self.has(&fix.approval()?.commit, "HEAD") {
            return self.landed(db, &fix).map(drop);
        }
        if let Body::Approval(Approved::Made(job)) = &mut fix.body
            && is_cut_off
        {
            job.left = job.left.cut_off(CutOff::Killed);
        }
        assert!(fix.outcome.is_none());
        line::write(db, &fix, Some(0))
    }
}
