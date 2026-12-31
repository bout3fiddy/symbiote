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
        let mut receipt = self.local_receipt(outcome, None, Some(why.to_owned()));
        if let Some(policy) = &job.policy {
            receipt.repository.clone_from(&policy.repository);
        }
        self.end(&[(latest, receipt)], |db, id| journal::explain(db, id, why))?;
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

const REPORTS: &str = "SELECT json_array(id, same ->> '$.check', state = 'waiting' OR EXISTS (
        SELECT 1 FROM line child WHERE child.parent = line.id AND child.state = 'waiting'
            AND child.kind = 'files') AND NOT EXISTS (
        SELECT 1 FROM line child WHERE child.parent = line.id AND child.state = 'taken'))
    FROM line WHERE kind = 'bug' AND state IN ('waiting', 'taken') AND json_valid(same)
        AND same ->> '$.check' IS NOT NULL";

fn workflow_job(name: &str) -> Option<&str> {
    let (workflow, job) = name.split_once(" / ")?;
    workflow.parse::<u64>().ok()?;
    Some(job)
}

pub(super) fn update(
    db: &Saving<'_>,
    (gate, current): (Gate, &str),
    green: &Checks,
    latest: Option<(&str, Checks)>,
    reports: Vec<(Draft, Value)>,
) -> Result<bool> {
    assert!(latest.is_none() || gate == Gate::Failed);
    assert!(green.previous_failures.is_empty());
    assert!(green.passed.is_empty() || gate == Gate::Passed);
    assert!(green.failed.is_empty() || gate == Gate::Passed);
    assert!(reports.is_empty() || latest.is_some());
    let mut complete = true;
    let mut open = std::collections::BTreeSet::new();
    if gate == Gate::Passed || latest.is_some() {
        for (id, name, idle) in rows::<(u64, String, u8)>(db, REPORTS, [])? {
            if gate == Gate::Passed
                && workflow_job(&name).is_some()
                && (!green.passed.contains(&name) || green.failed.contains_key(&name))
            {
                continue;
            }
            if let Some((head, now)) = &latest
                && (*head != current
                    || !now.passed.contains(&name)
                    || now.failed.contains_key(&name))
            {
                open.insert(name);
                continue;
            }
            if idle == 1 {
                line::drop_bug(db, id, None, Outcome::Stale)?;
            } else {
                complete = false;
            }
        }
    }
    let Some((head, now)) = latest else {
        return Ok(complete);
    };
    let closed = "UPDATE line SET same = json_set(same, '$.head', ?2)
        WHERE kind = 'bug' AND state = 'done' AND json_valid(same)
        AND same ->> '$.check' = ?1 AND same ->> '$.head' IN (?2, ?3, ?4)";
    let append = "UPDATE line SET same = json_set(same, '$.head', ?4),
        words = iif(instr(words, ?1), words,
            substr(words, 1, instr(words, char(10))) ||
            substr(substr(words, instr(words, char(10)) + 1) || char(10) || ?1,
                instr(words, char(10)) - ?3))
        WHERE kind = 'bug' AND state <> 'done' AND json_valid(same) AND same ->> '$.check' = ?2";
    for (name, why) in now.failed {
        if let Some(job) = workflow_job(&name)
            && open.contains(job)
        {
            continue;
        }
        let args = (why.text, &name, line::WORDS_CHARS_MAX, head);
        let previous = now.previous_failures.get(&name);
        if db.execute(append, args)? == 0
            && let Some((draft, key)) = reports.iter().find(|(_, key)| key["check"] == name)
            && db.execute(closed, (&name, head, key["head"].as_str(), previous))? == 0
        {
            let mut key = key.clone();
            key["head"] = json!(head);
            line::add_as(db, draft, Some(&key.to_string()))?;
        }
    }
    Ok(complete)
}

impl Repo {
    pub(super) fn green_reports(
        &self,
        gate: Gate,
        remote: &mut impl Remote,
        policy: &Policy,
        head: &str,
    ) -> Result<Checks> {
        assert!(sha(head));
        if gate == Gate::Passed {
            let open = self.read::<(u64, String, u8)>(REPORTS, [])?;
            if open.iter().any(|(_, name, _)| workflow_job(name).is_some()) {
                return remote.main_results(policy, head);
            }
        }
        Ok(Checks::default())
    }

    pub fn watch_main(
        &self,
        remote: &mut impl Remote,
        policy: &Policy,
        head: &str,
    ) -> Result<bool> {
        assert!(sha(head));
        let parked = Parked {
            head,
            base: head,
            ..Default::default()
        };
        if remote.unchanged(policy, Some(parked))? {
            return Ok(true);
        }
        let gate = remote.checks(policy, &policy.branch, head)?;
        let ours = "SELECT '1' FROM line WHERE kind = 'approval' AND state <> 'done'
            AND body ->> '$.phase.monitoring' = ?1 LIMIT 1";
        let mut reports = vec![];
        let latest = match gate {
            Gate::Failed => {
                let past = self.main_history(head);
                remote.rerun(policy, head, &past.lines().collect::<Vec<_>>())?
            }
            _ => None,
        };
        if let Some(now) = &latest
            && self.read::<u64>(ours, [head])?.is_empty()
        {
            for (name, why) in &now.failed {
                reports.push(self.regression(head, &mut [], name, why, None)?);
            }
        }
        let latest = latest.map(|checks| (head, checks));
        let green = self.green_reports(gate, remote, policy, head)?;
        let complete = self.change(|db| update(db, (gate, head), &green, latest, reports))?;
        if complete {
            remote.remember(policy, parked)?;
        }
        Ok(complete)
    }

    pub(super) fn main_reports(
        &self,
        (head, base): (&str, &str),
        group: &mut [(Row, Receipt)],
        now: &Checks,
        last: &Checks,
        before: &Checks,
    ) -> Result<Vec<(Draft, Value)>> {
        assert_ne!(head, base);
        assert!(!group.is_empty());
        let mut reports = vec![];
        for (name, why) in &now.failed {
            if !last.failed.contains_key(name) {
                continue;
            }
            if let Some(previous) = now.previous_failures.get(name) {
                assert_ne!(previous, head);
                assert!(sha(previous));
                reports.push(self.regression(previous, &mut [], name, why, None)?);
            } else if before.failed.contains_key(name) {
                reports.push(self.regression(base, &mut [], name, why, None)?);
            } else if before.passed.contains(name) {
                reports.push(self.regression(head, group, name, why, None)?);
            } else {
                reports.push(self.regression(head, &mut [], name, why, None)?);
            }
        }
        if !now.previous_failures.is_empty() {
            for (_, receipt) in group.iter_mut() {
                receipt.before = Some(Gate::Failed);
            }
        }
        let receipt = &mut group[0].1;
        if !receipt.shared && !receipt.is_sent_back && receipt.before != Some(Gate::Failed) {
            receipt.own = Some(Gate::Missing);
        }
        Ok(reports)
    }

    pub(super) fn regression(
        &self,
        head: &str,
        group: &mut [(Row, Receipt)],
        name: &str,
        failure: &Refusal,
        title: Option<String>,
    ) -> Result<(Draft, Value)> {
        let sql = "SELECT json_array(json_object('target', r.record ->> '$.run.target',
                'runtime', r.record ->> '$.runtime', 'harm', bug.harm), r.record -> '$.changed')
            FROM json_each(?1) JOIN run r ON r.id = value
            LEFT JOIN line bug ON bug.id = r.record ->> '$.run.bug' ORDER BY key";
        let ids: Vec<_> = group.iter().map(|(row, _)| row.run).collect();
        assert!(ids.iter().all(Option::is_some));
        let data = self.read::<(Bug, Vec<String>)>(sql, [json!(ids).to_string()])?;
        ensure!(data.len() == group.len(), "missing landed run");
        assert!(sha(head));
        let named = |&i: &usize| data[i].1.iter().any(|path| failure.mentions(path));
        let take = match (0..data.len()).filter(named).collect::<Vec<_>>().as_slice() {
            [one] => *one..*one + 1,
            _ => 0..data.len(),
        };
        let parent = group.get(take.start).and_then(|(row, _)| row.parent);
        let first = data.get(take.start);
        let mut bug = first.map(|(bug, _)| bug.clone()).unwrap_or_default();
        let mut files = vec![];
        for at in take.clone() {
            let (one, paths) = &data[at];
            let receipt = &mut group[at].1;
            assert_eq!(receipt.outcome, Outcome::Landed);
            receipt.is_sent_back = true;
            bug.harm = bug.harm.max(one.harm);
            files.extend(paths.iter().map(String::as_str));
        }
        let key = json!({"check":name,"runs":&ids[take],"head":head});
        let title = title.unwrap_or_else(|| format!("{name} failed on main.\n"));
        let title = clipped(&title, line::WORDS_CHARS_MAX);
        let touched;
        if group.is_empty() {
            touched = self.touched(head);
            files.extend(touched.split_terminator('\0'));
        }
        let log = format!("{}\n{}", files.join(", "), failure.text.trim());
        let room = line::WORDS_CHARS_MAX - title.chars().count();
        let cut = log.char_indices().rev().nth(room);
        let start = cut.map_or(0, |(at, c)| at + c.len_utf8());
        let draft = Draft {
            parent,
            words: format!("{title}{}", &log[start..]),
            body: Body::Bug(bug),
            added_by: AGENT.into(),
            run: None,
        };
        Ok((draft, key))
    }
}
