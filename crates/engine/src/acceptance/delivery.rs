use super::shared::still_free;
use super::*;
use symbiote_core::accept::{Next, is_refused, overdue, withdraw};
use symbiote_core::{Action, Severity, Step as Check, clipped};

const SETTLED_MAX: usize = 8;

enum Failure {
    Stale,
    Displaced,
    Recheck(Outcome),
    Local(String),
    Remote(Refusal, bool),
}

struct Observation {
    current: String,
    branch: Option<String>,
    contains_merge: bool,
    gate: Gate,
    next: Next,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Absent {
    position: usize,
    name: String,
    peers: Option<String>,
}

impl Claimed {
    pub(super) fn park(&self, remote: &mut impl Remote) -> Result<Option<Parked<'_>>> {
        assert!(!self.job.is_merged());
        assert!(matches!(self.job.phase, Phase::Checking(_)));
        let parked = self.parked()?;
        if parked.is_some_and(|p| p.expired) {
            self.job.clear_branch(remote)?;
        }
        Ok(parked)
    }

    fn parked(&self) -> Result<Option<Parked<'_>>> {
        let Some(since) = self.job.blocked_ms else {
            return Ok(None);
        };
        assert!(!self.job.is_merged());
        assert!(matches!(self.job.phase, Phase::Checking(_)));
        Ok(Some(Parked {
            id: self.id,
            head: self.job.phase.sha().context("missing candidate")?,
            base: self.job.parent(),
            since,
            expired: withdraw(since, crate::now_ms()?),
        }))
    }
}

impl Observation {
    fn settling(&self, job: &Approval) -> bool {
        assert!(self.next != Next::Merge || self.gate == Gate::Passed);
        assert!(self.next != Next::Learn || job.is_merged());
        matches!(self.next, Next::Wait | Next::Merge) && matches!(job.phase, Phase::Checking(_))
    }
}

impl Repo {
    pub fn accept<R: Remote>(&self, id: u64, open: impl FnOnce() -> Result<R>) -> Result<Value> {
        assert!(id > 0);
        self.wake_deliveries()?;
        self.accept_with(id, crate::now_ms()?, || open().map(Some))
    }

    pub fn accept_with<R: Remote>(
        &self,
        id: u64,
        now_ms: u64,
        open: impl FnOnce() -> Result<Option<R>>,
    ) -> Result<Value> {
        assert!(id > 0);
        let trace = self.trace(id)?.context("unknown run")?;
        if let Some(receipt) = trace.delivery {
            return Ok(json!({"id":id,"delivery":receipt,"outcome":receipt.outcome}));
        }
        assert!(now_ms > 0);
        let mut fix = self.claim(&trace.run, now_ms, None)?;
        assert_eq!(fix.id, id);
        let step = self.deliver(&mut fix, &trace, open);
        if let Ok(Step::Ended(told)) = step {
            assert!(told["outcome"].is_string());
            return Ok(told);
        }
        let given = self.give_back(fix, &step);
        step.and(given)
    }

    fn deliver<R: Remote>(
        &self,
        fix: &mut Claimed,
        trace: &Trace,
        open: impl FnOnce() -> Result<Option<R>>,
    ) -> Result<Step> {
        assert_eq!(fix.id, trace.run.id);
        let is_known = fix.job.matches_run(&trace.run);
        let settled = matches!(fix.job.phase, Phase::Monitoring(_) | Phase::Merging(_));
        if !(settled || trace.can_be_sent() && is_known) {
            let mut remote = if fix.job.phase.sha().is_some() {
                open()?
            } else {
                None
            };
            return self.close(fix, remote.as_mut(), Gate::Missing, Failure::Stale);
        }
        ensure!(is_known, "pending identity mismatch");
        let Some(mut remote) = open()? else {
            return Ok(Step::Rests(Next::Retry, Gate::Missing));
        };
        let error = match self.drive(fix, &mut remote) {
            Err(error) if error.is::<Unfit>() => error,
            step => return step,
        };
        eprintln!("{error:#}");
        self.close(fix, Some(&mut remote), Gate::Missing, Failure::Stale)
    }

    fn close<R: Remote>(
        &self,
        fix: &mut Claimed,
        remote: Option<&mut R>,
        gate: Gate,
        failure: Failure,
    ) -> Result<Step> {
        assert!(!fix.job.is_merged());
        let previous = fix.job.clone();
        let send_back = matches!(failure, Failure::Remote(..) | Failure::Displaced);
        let can_split = !matches!(
            failure,
            Failure::Stale | Failure::Recheck(Outcome::Interrupted)
        );
        let (outcome, told, regression) = match failure {
            Failure::Remote(told, new) => (Outcome::Rejected, told, Some(new)),
            Failure::Recheck(end) => (end, Refusal::default(), None),
            Failure::Local(text) => (
                Outcome::Rejected,
                Refusal {
                    text,
                    tests: vec![],
                },
                None,
            ),
            _ => (Outcome::Stale, Refusal::default(), None),
        };
        assert_ne!(outcome, Outcome::Landed);
        let next = if !fix.job.riders().is_empty() {
            if can_split && matches!(fix.job.phase, Phase::Checking(_)) {
                self.divide(fix, &told)?
            } else {
                self.release(fix, true, false)?;
                Step::Rests(Next::Retry, gate)
            }
        } else if can_split && self.part_delivery(fix, &told)? {
            Step::Rests(Next::Rebase, gate)
        } else {
            let passed = if let Some(regression) = regression {
                self.retry_check(fix, told.tests, regression)?
            } else {
                Some(vec![])
            };
            if let Some(passed) = passed {
                let mut receipt = fix.job.receipt(outcome, gate, None)?;
                receipt.is_sent_back = send_back;
                let why = Some(told.text.as_str()).filter(|s| !s.is_empty());
                receipt.note = why.filter(|_| regression.is_none()).map(str::to_owned);
                Step::Ended(self.end(&[(fix.row.clone(), receipt)], |db, id| {
                    journal::flaked(db, id, passed)?;
                    why.map_or(Ok(()), |text| journal::explain(db, id, text))
                })?)
            } else {
                Step::Reruns
            }
        };
        if let Some(remote) = remote {
            let _ = previous.clear_branch(remote);
        }
        Ok(next)
    }

    fn drive(&self, fix: &mut Claimed, remote: &mut impl Remote) -> Result<Step> {
        let unchanged = remote.unchanged(&fix.policy, fix.parked()?)?;
        let main = Main::read(&self.store().open()?)?;
        assert_eq!(fix.row.merged().is_some(), fix.job.is_merged());
        if let Some(head) = fix.row.merged() {
            let newest = main.merged.first();
            ensure!(newest == Some(&fix.row), "the delivery went on");
            if let Err(error) = self.follow_main(head) {
                eprintln!("Main stays as it was: {error:#}");
            }
        }
        if let Some(on) = &fix.job.on
            && matches!(fix.job.phase, Phase::Checking(_) | Phase::Publishing(_))
            && self.row(on.row)?.merged() != Some(&on.sha)
        {
            return self.discard(fix, remote, false);
        }
        if matches!(fix.job.phase, Phase::Checking(_))
            && fix.job.proven_on.is_none()
            && self.green_head(fix, &main, remote)?
        {
            return Ok(Step::Rests(Next::Merge, Gate::Passed));
        }
        if unchanged {
            return Ok(Step::Rests(Next::Wait, Gate::Failed));
        }
        let observed = self.observe(fix, remote)?;
        self.advance(fix, &main, remote, observed)
    }

    fn advance(
        &self,
        fix: &mut Claimed,
        main: &Main,
        remote: &mut impl Remote,
        observed: Observation,
    ) -> Result<Step> {
        assert_eq!(fix.row.state, Progress::Taken);
        assert!(observed.next != Next::Merge || observed.gate == Gate::Passed);
        if fix.job.on.is_some() && observed.next == Next::Rebase {
            return self.discard(fix, remote, observed.gate == Gate::Failed);
        }
        assert!(observed.next != Next::Rebase || !fix.job.is_merged());
        let is_sent = matches!(fix.job.phase, Phase::Checking(_));
        let is_due = observed.settling(&fix.job);
        let is_late =
            is_due && observed.gate == Gate::Missing && overdue(fix.job.sent_ms, crate::now_ms()?);
        let absent = observed.next == Next::Stale && observed.branch.is_none();
        let unproven = fix.job.proven_on.is_some();
        let waiting = observed.next == Next::Wait || unproven && observed.next == Next::Merge;
        let parked = fix.job.blocked_ms.is_some() && (waiting || absent);
        if is_late || parked {
            let (current, base) = (&observed.current, fix.job.parent());
            let gate = remote.checks(&fix.policy, &fix.policy.branch, base)?;
            if parked && absent && observed.gate == Gate::Failed && gate == Gate::Failed {
                return self.settle_failure(fix, main, remote, current, Some(gate));
            }
            if parked && observed.gate != Gate::Passed && current == base && self.explained(fix)? {
                fix.park(remote)?;
                return Ok(Step::Rests(Next::Wait, Gate::Failed));
            }
            if main.waits(self, fix, remote, current, gate)? {
                return Ok(Step::Rests(Next::Wait, Gate::Failed));
            }
            if !absent && !is_late {
                fix.job.blocked_ms = None;
            }
        }
        let is_open = is_due
            || fix.job.phase == Phase::Preparing
            || is_sent && matches!(observed.next, Next::Rebase | Next::Reject);
        if is_open && unproven {
            assert!(!is_due || observed.current == *fix.job.parent());
            let trace = self.trace(fix.id)?.context("missing trace")?;
            match self.next_check(&trace, &fix.job, &observed)? {
                Some(Check::Publish(proven)) => self.rechecked(fix, &trace, &proven)?,
                Some(Check::Stop(outcome))
                    if observed.next != Next::Rebase || outcome == Outcome::Rejected =>
                {
                    let failure = trace
                        .project_refusal(fix.job.rechecked_after)
                        .map_or(Failure::Recheck(outcome), |why| Failure::Local(why.clone()));
                    return self.close(fix, Some(remote), observed.gate, failure);
                }
                _ => {}
            }
        }
        if is_late || parked && absent {
            self.release(fix, false, false)?;
            fix.job.clear_branch(remote)?;
            return Ok(Step::Rests(Next::Retry, observed.gate));
        }
        if is_due && fix.job.proven_on.is_some() {
            return Ok(Step::Rests(Next::Wait, observed.gate));
        }
        if observed.next == Next::Rebase {
            return self.advance_rebase(fix, main, remote, observed);
        }
        self.advance_delivery(fix, main, remote, observed)
    }

    fn discard(&self, fix: &mut Claimed, remote: &mut impl Remote, failed: bool) -> Result<Step> {
        assert!(fix.job.on.is_some());
        assert!(!fix.job.is_merged());
        let is_lone = fix.job.riders().is_empty();
        self.release(fix, failed, false)?;
        if fix.job.clear_branch(remote)? && !is_lone {
            fix.job.refused = None;
        }
        Ok(Step::Rests(Next::Rebase, Gate::Missing))
    }

    fn next_check(
        &self,
        trace: &Trace,
        job: &Approval,
        observed: &Observation,
    ) -> Result<Option<Check>> {
        assert!(job.proven_on.is_some());
        let step = match self.recheck_step(trace, job) {
            Ok(None) if observed.settling(job) && overdue(job.sent_ms, crate::now_ms()?) => {
                return Ok(Some(Check::Stop(Outcome::Stale)));
            }
            Err(error) if !observed.settling(job) && error.is::<Unfit>() => return Ok(None),
            step => step?,
        };
        if step.is_some() || observed.gate != Gate::Passed {
            return Ok(step);
        }
        let last = trace.last_recheck(job.rechecked_after);
        assert!(matches!(last, Some((_, None))));
        let is_over = last == Some((Action::Prove, None)) || self.is_update(trace)?;
        Ok(is_over.then_some(Check::Stop(Outcome::Stale)))
    }

    fn advance_rebase(
        &self,
        fix: &mut Claimed,
        main: &Main,
        remote: &mut impl Remote,
        observed: Observation,
    ) -> Result<Step> {
        let is_red = observed.gate == Gate::Failed;
        let current = &observed.current;
        let mut cleared = false;
        if is_red && fix.job.riders().is_empty() {
            match self.settle_failure(fix, main, remote, current, None)? {
                step @ (Step::Ended(_) | Step::Rests(Next::Rebase, _)) => return Ok(step),
                Step::Reruns => cleared = remote.branch(&fix.policy, &fix.job.branch)?.is_none(),
                Step::Rests(..) => {}
            }
        }
        let is_displaced = fix.job.phase.sha().is_some();
        assert!(!cleared || !is_displaced);
        let stays_alone = is_red || fix.job.refused.is_some();
        if is_displaced {
            self.release(fix, is_red, true)?;
        }
        if !cleared {
            fix.job.clear_branch(remote)?;
        }
        if is_displaced && !stays_alone {
            fix.job.refused = None;
        }
        let Observation { current, gate, .. } = observed;
        assert_ne!(fix.job.base, current);
        assert!(!fix.job.is_merged());
        if !self.rebase_delivery(fix, &current)? {
            return self.close(fix, Some(remote), gate, Failure::Displaced);
        }
        assert_eq!(fix.job.phase, Phase::Preparing);
        Ok(Step::Rests(Next::Rebase, gate))
    }

    pub(super) fn write_allowed(&self, id: u64, job: &Approval) -> Result<Bundle> {
        let bundle = self.bundle(id, job.on.as_ref())?;
        assert_eq!(bundle.ticket.id, id);
        assert!(bundle.ticket.proposal.is_some());
        ensure!(
            bundle.allowed
                && job.matches_run(&bundle.ticket)
                && Some(self.binding()?) == job.policy
                && bundle.tree == job.tree,
            "policy or tree changed"
        );
        Ok(bundle)
    }

    fn observe(&self, fix: &Claimed, remote: &mut impl Remote) -> Result<Observation> {
        let (policy, job) = (&fix.policy, &fix.job);
        let own = match &job.phase {
            Phase::Checking(head) => remote.checks(policy, &job.branch, head)?,
            Phase::Monitoring(head) => remote.checks(policy, &policy.branch, head)?,
            _ => Gate::Missing,
        };
        if own == Gate::Running
            && job.blocked_ms.is_none()
            && !job.is_merged()
            && job.on.is_none()
            && !overdue(job.sent_ms, crate::now_ms()?)
        {
            assert!(matches!(job.phase, Phase::Checking(_)));
            assert!(job.blocked_ms.is_none());
            assert_ne!(job.phase.sha(), Some(&*job.base));
            return Ok(Observation {
                current: job.base.clone(),
                branch: None,
                contains_merge: false,
                gate: Gate::Running,
                next: Next::Wait,
            });
        }
        let current = remote.current(policy)?;
        ensure!(sha(&current), "invalid default branch head");
        let parent = job.parent();
        if !matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_)) && current == *parent {
            if job.on.is_some() {
                self.follow_main(parent)?;
            }
            self.write_allowed(fix.id, job)?;
        }
        let is_unsure = own != Gate::Passed || !job.is_merged();
        let ancestor = match job.phase.sha() {
            Some(head) if is_unsure && current != *parent && current != head => {
                remote.contains(policy, head, &current)?
            }
            _ => false,
        };
        let branch = if matches!(job.phase, Phase::Publishing(_) | Phase::Checking(_)) {
            remote.branch(policy, &job.branch)?
        } else {
            None
        };
        assert!(!ancestor || current != *parent);
        let gate = if ancestor && job.is_merged() {
            remote.checks(policy, &policy.branch, &current)?
        } else {
            own
        };
        let next = job
            .phase
            .decide(parent, &current, branch.as_deref(), gate, ancestor);
        if next == Next::Rebase {
            assert!(!job.is_merged());
            assert_eq!(gate, own);
        }
        Ok(Observation {
            contains_merge: job.is_merged() && (ancestor || job.phase.sha() == Some(&current)),
            current,
            branch,
            gate,
            next,
        })
    }

    fn advance_delivery(
        &self,
        fix: &mut Claimed,
        main: &Main,
        remote: &mut impl Remote,
        observed: Observation,
    ) -> Result<Step> {
        let (next, gate) = (observed.next, observed.gate);
        if observed.settling(&fix.job)
            && let Some(failure) = self.refusal(fix)?
        {
            return self.close(fix, Some(remote), gate, failure);
        }
        match next {
            Next::Publish => {
                if !self.publish_candidate(fix, remote)? {
                    return Ok(Step::Rests(Next::Wait, Gate::Running));
                }
            }
            Next::Check => {
                let head = observed.branch.context("missing branch")?;
                fix.job.phase = Phase::Checking(head);
            }
            Next::Merge => self.merge_candidate(fix, main, remote, &mut [])?,
            Next::Monitor => {
                let _ = fix.job.clear_branch(remote);
                self.record_merge(fix, main, &mut [])?;
            }
            Next::Learn => return self.settle_landing(fix, main, remote, observed),
            Next::Reject => return self.settle_failure(fix, main, remote, &observed.current, None),
            Next::Stale if fix.job.is_merged() => {
                assert_eq!(main.merged.first(), Some(&fix.row));
                let (lost, at) = (std::slice::from_ref(&fix.row), (gate, &*observed.current));
                let told = self.settle(lost, &fix.policy, remote, at)?;
                let _ = fix.job.clear_branch(remote);
                return Ok(told.map_or(Step::Rests(Next::Wait, gate), Step::Ended));
            }
            Next::Rebase | Next::Stale => {
                return self.close(fix, Some(remote), gate, Failure::Stale);
            }
            Next::Retry => match &fix.job.phase {
                Phase::Merging(head) => fix.job.phase = Phase::Checking(head.clone()),
                _ => {
                    self.release(fix, true, false)?;
                    fix.job.clear_branch(remote)?;
                }
            },
            Next::Wait if fix.job.is_merged() && gate == Gate::Missing => {
                remote.rerun(&fix.policy, &observed.current, &[&observed.current])?;
            }
            Next::Wait => {}
        }
        if fix.job.is_merged() && (next != Next::Wait || observed.contains_merge) {
            let poll = (next == Next::Wait).then_some(fix.row.takes);
            let earlier = &main.merged[usize::from(poll.is_some())..];
            let confirmed =
                self.confirm_earlier(earlier, &fix.policy, remote, &observed.current, poll);
            if let Err(error) = confirmed {
                eprintln!("Earlier merges stay unconfirmed: {error:#}");
            }
        }
        assert_eq!(fix.row.run, Some(fix.id));
        assert!(next != Next::Publish || fix.job.phase.sha().is_some());
        assert!(next != Next::Monitor || fix.job.is_merged());
        Ok(Step::Rests(next, gate))
    }

    fn settle_landing(
        &self,
        fix: &Claimed,
        main: &Main,
        remote: &mut impl Remote,
        observed: Observation,
    ) -> Result<Step> {
        let (policy, gate) = (&fix.policy, observed.gate);
        assert!(matches!(gate, Gate::Passed | Gate::Failed));
        assert!(fix.job.is_merged());
        if gate == Gate::Failed {
            let earlier = &main.merged[1..];
            let next = self.confirm_earlier(earlier, policy, remote, &observed.current, None)?;
            if next != Next::Learn {
                return Ok(Step::Rests(next, gate));
            }
        }
        let oldest = main.merged.chunks(SETTLED_MAX).last();
        let oldest = oldest.context("nothing merged")?;
        let told = self.settle(oldest, policy, remote, (gate, &observed.current))?;
        let Some(told) = told else {
            return Ok(Step::Reruns);
        };
        if main.merged.len() > SETTLED_MAX {
            return Ok(Step::Rests(Next::Retry, gate));
        }
        let _ = fix.job.clear_branch(remote);
        Ok(Step::Ended(told))
    }

    fn settle(
        &self,
        merged: &[Row],
        policy: &Policy,
        remote: &mut impl Remote,
        (gate, current): (Gate, &str),
    ) -> Result<Option<Value>> {
        assert_ne!(gate, Gate::Running);
        assert!(sha(current));
        assert!((1..=SETTLED_MAX).contains(&merged.len()));
        let mut ended = vec![];
        let mut reports = vec![];
        let mut latest: Option<(&str, Checks)> = None;
        for row in merged {
            let job = row.approval()?;
            let head = job.phase.sha().context("missing merged revision")?;
            let own = remote.checks(policy, &policy.branch, head)?;
            let is_kept = head == current || remote.contains(policy, head, current)?;
            let mut receipt = job.receipt(Outcome::Landed, gate, Some(own))?;
            let mut parent = None;
            if receipt.is_red_after() {
                let past = self.main_history(job.parent());
                let (before, base) = self.main_checks(remote, policy, &past)?;
                parent = (is_kept && own == Gate::Failed).then_some((base, past));
                if [own, before].contains(&Gate::Running) {
                    return Ok(None);
                }
                receipt.before = Some(before);
            }
            let start = ended.len();
            ended.push((row.clone(), receipt.clone().kept(is_kept)));
            for rider in job.riders() {
                let mut receipt = receipt.clone();
                receipt.merged = Some(rider.sha.clone());
                let is_left = !is_kept && remote.contains(policy, &rider.sha, current)?;
                if is_left {
                    receipt.gate = remote.checks(policy, &policy.branch, &rider.sha)?;
                    if receipt.gate == Gate::Running {
                        return Ok(None);
                    }
                    (receipt.own, receipt.before) = (Some(receipt.gate), None);
                }
                ended.push((self.row(rider.row)?, receipt.kept(is_kept || is_left)));
            }
            if let Some((base, past)) = parent {
                let history = std::iter::once(head)
                    .chain(past.lines())
                    .collect::<Vec<_>>();
                let Some(now) = remote.rerun(policy, current, &history)? else {
                    return Ok(None);
                };
                let before = if now.failed.is_empty() {
                    Checks::default()
                } else {
                    remote.main_results(policy, &base)?
                };
                let last = latest.as_ref().map_or(&now, |(_, checks)| checks);
                let group = &mut ended[start..];
                reports.extend(self.main_reports((head, &base), group, &now, last, &before)?);
                latest.get_or_insert((head, now));
            }
        }
        assert!(ended.len() >= merged.len());
        let green = self.green_reports(gate, remote, policy, current)?;
        self.end(&ended, |db, _| {
            reopen::update(db, (gate, current), &green, latest, reports).map(drop)
        })
        .map(Some)
    }

    fn confirm_earlier(
        &self,
        merged: &[Row],
        policy: &Policy,
        remote: &mut impl Remote,
        current: &str,
        poll: Option<u32>,
    ) -> Result<Next> {
        let merged = match poll {
            Some(turn) if !merged.is_empty() => &merged[turn as usize % merged.len()..],
            _ => merged,
        };
        let mut gates = vec![];
        for row in merged {
            let head = row.merged().context("missing merged revision")?;
            let gate = remote.checks(policy, &policy.branch, head)?;
            if gate == Gate::Passed {
                break;
            }
            if poll.is_some() {
                if gate == Gate::Failed {
                    self.settle(&merged[..1], policy, remote, (gate, current))?;
                }
                return Ok(Next::Wait);
            }
            gates.push(gate);
        }
        let (open, held) = merged.split_at(gates.len());
        let last = gates.iter().rposition(|g| *g == Gate::Running);
        let mut after = last.map_or(0, |at| at + 1)..open.len();
        let red = after
            .find(|&at| gates[at] == Gate::Failed)
            .unwrap_or(open.len());
        let sure = &open[red..];
        let held = held.chunks(SETTLED_MAX).map(|rows| (rows, Gate::Passed));
        let sure = sure.chunks(SETTLED_MAX).map(|rows| (rows, Gate::Failed));
        let mut next = if last.is_some() {
            Next::Wait
        } else {
            Next::Learn
        };
        for (rows, gate) in held.rev().chain(sure.rev()) {
            let told = self.settle(rows, policy, remote, (gate, current))?;
            if told.is_none() {
                break;
            }
            next = Next::Retry;
        }
        assert!(next != Next::Retry || !merged.is_empty());
        assert!(gates.len() <= merged.len());
        Ok(next)
    }

    pub(super) fn main_history(&self, base: &str) -> String {
        assert!(sha(base));
        let count = format!("-{SETTLED_MAX}");
        let past = self.git(&["rev-list", "--first-parent", &count, base]);
        let past = past.unwrap_or_else(|_| base.to_owned());
        assert_eq!(past.lines().next(), Some(base));
        past
    }

    fn main_checks(
        &self,
        remote: &mut impl Remote,
        policy: &Policy,
        past: &str,
    ) -> Result<(Gate, String)> {
        assert!(!policy.branch.is_empty());
        for at in past.lines() {
            assert!(sha(at));
            let gate = remote.checks(policy, &policy.branch, at)?;
            if gate != Gate::Missing {
                return Ok((gate, at.to_owned()));
            }
        }
        let base = past.lines().next().context("missing main history")?;
        Ok((Gate::Missing, base.to_owned()))
    }

    fn settle_failure(
        &self,
        fix: &mut Claimed,
        main: &Main,
        remote: &mut impl Remote,
        current: &str,
        known: Option<Gate>,
    ) -> Result<Step> {
        assert!(matches!(fix.job.phase, Phase::Checking(_)));
        let parent = fix.job.parent();
        let moved = current != parent;
        let gate = match known {
            Some(gate) => gate,
            None => remote.checks(&fix.policy, &fix.policy.branch, parent)?,
        };
        if gate == Gate::Missing && !moved && !overdue(fix.job.sent_ms, crate::now_ms()?) {
            main.waits(self, fix, remote, current, gate)?;
            return Ok(Step::Rests(Next::Wait, Gate::Failed));
        }
        let head = fix.job.phase.sha().context("missing checked revision")?;
        assert_ne!(head, parent);
        let policy = &fix.policy;
        let base = (gate != Gate::Missing).then_some(parent.as_str());
        let (results, before) = compare(remote, policy, &fix.job.branch, head, base)?;
        self.record_gate_failure(fix.id, head, parent, &results, &before)?;
        let mut failures = results.regressions(&before);
        let regression = !failures.is_empty();
        let absent = Self::blamed_jobs(&self.store().open()?, fix)?;
        for job in &absent {
            let failed = results
                .failed
                .iter()
                .nth(job.position)
                .context("missing failed job")?;
            ensure!(
                job.name == clipped(failed.0, NAME_BYTES_MAX),
                "failed job changed"
            );
            if job.peers.is_some() {
                self.report_shared(fix, failed, job)?;
            } else if !regression {
                failures.push(failed);
            }
        }
        if failures.is_empty() && moved {
            failures = unexplained(&results, &before, &absent);
        }
        if failures.is_empty() {
            if fix.job.blocked_ms.is_some() && moved {
                fix.park(remote)?;
                return Ok(Step::Rests(Next::Wait, Gate::Failed));
            }
            if !absent.is_empty() && results.failed.len() == absent.len() {
                fix.job.blocked_ms.get_or_insert(crate::now_ms()?);
                fix.park(remote)?;
                return Ok(Step::Rests(Next::Wait, Gate::Failed));
            }
            if (gate != Gate::Missing || moved) && main.waits(self, fix, remote, current, gate)? {
                return Ok(Step::Rests(Next::Wait, Gate::Failed));
            }
            failures.extend(&results.failed);
        }
        let failed = remote_failure(&before, failures, regression);
        self.close(fix, Some(remote), Gate::Failed, failed)
    }

    fn record_gate_failure(
        &self,
        id: u64,
        head: &str,
        parent: &str,
        candidate: &Checks,
        before: &Checks,
    ) -> Result<()> {
        assert!(id > 0);
        assert!(sha(head) && sha(parent));
        assert_ne!(head, parent);
        let passed = candidate
            .passed
            .iter()
            .filter(|name| before.lacks(name))
            .take(CHECKS_MAX)
            .map(|name| clipped(name, NAME_BYTES_MAX))
            .collect::<Vec<_>>();
        let jobs = json!({
            "candidate": failed_jobs(candidate, Some(before)),
            "parent": failed_jobs(before, None),
            "passed": passed,
        });
        let save = "INSERT INTO gate_failure (run, head, parent, jobs) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(run) DO UPDATE SET
                head = excluded.head, parent = excluded.parent, jobs = excluded.jobs
            WHERE head <> excluded.head OR parent <> excluded.parent OR jobs <> excluded.jobs";
        self.change(|db| {
            let saved = db.execute(save, (id, head, parent, jobs.to_string()))?;
            assert!(saved <= 1);
            Ok(())
        })
    }

    fn explained(&self, fix: &Claimed) -> Result<bool> {
        assert!(fix.job.blocked_ms.is_some());
        assert!(matches!(fix.job.phase, Phase::Checking(_)));
        let jobs = Self::blamed_jobs(&self.store().open()?, fix)?;
        Ok(!jobs.is_empty() && jobs.iter().all(|job| job.peers.is_some()))
    }

    fn blamed_jobs(db: &Connection, fix: &Claimed) -> Result<Vec<Absent>> {
        let head = fix.job.phase.sha().context("missing checked revision")?;
        assert_eq!(fix.row.run, Some(fix.id));
        assert_ne!(head, fix.job.parent());
        let sql = "WITH own(position, name, fingerprint) AS MATERIALIZED (
                SELECT j.key, j.value ->> '$.name', j.value ->> '$.fingerprint'
                FROM gate_failure g, json_each(g.jobs, '$.candidate') j
                WHERE g.run = ?1 AND g.head = ?2 AND g.parent = ?3
                    AND j.value ->> '$.parent_status' = 'absent'
            ), passed(name, votes) AS (
                SELECT j.value, count(DISTINCT g.head)
                FROM gate_failure g, json_each(g.jobs, '$.passed') j
                WHERE g.parent = ?3 AND j.value IN (SELECT name FROM own)
                GROUP BY j.value
            ), failed(name, fingerprint, votes, peers) AS (
                SELECT j.value ->> '$.name', j.value ->> '$.fingerprint',
                    count(DISTINCT g.head),
                    group_concat('Run ' || g.run || ' on ' || (l.body ->> '$.branch'),
                        char(10) ORDER BY g.run)
                FROM gate_failure g JOIN line l ON l.run = g.run,
                    json_each(g.jobs, '$.candidate') j
                WHERE g.parent = ?3 AND l.kind = 'approval' AND l.state IN ('waiting', 'taken')
                    AND j.value ->> '$.name' IN (SELECT name FROM own)
                    AND j.value ->> '$.fingerprint' IS NOT NULL
                GROUP BY 1, 2 HAVING count(DISTINCT g.head) >= 2
            )
            SELECT json_array(own.position, own.name, substr(max(f.peers), -?4))
            FROM own LEFT JOIN passed p ON p.name = own.name
            LEFT JOIN failed f ON f.name = own.name AND f.votes > coalesce(p.votes, 0)
                AND (own.fingerprint IS NULL OR own.fingerprint = f.fingerprint)
            GROUP BY own.position ORDER BY own.position";
        let args = (fix.id, head, fix.job.parent(), line::WORDS_CHARS_MAX);
        let jobs = rows::<Absent>(db, sql, args)?;
        ensure!(jobs.len() <= CHECKS_MAX, "too many failed jobs");
        ensure!(
            jobs.iter().all(|job| job.position < CHECKS_MAX),
            "invalid failed job position"
        );
        Ok(jobs)
    }

    fn report_shared(
        &self,
        fix: &Claimed,
        (name, failure): (&String, &Refusal),
        job: &Absent,
    ) -> Result<()> {
        let parent = fix.job.parent();
        let peers = job.peers.as_ref().context("missing failing peers")?;
        assert!(sha(parent));
        assert!(!peers.is_empty());
        let skip = "SELECT EXISTS (
                SELECT 1 FROM gate_failure g JOIN line l ON l.run = g.run
                WHERE g.parent = ?1 AND l.kind = 'approval' AND l.state IN ('waiting', 'taken')
                    AND g.jobs -> '$.passed' IS NULL
            ) OR EXISTS (
                SELECT 1 FROM line WHERE kind = 'bug' AND json_valid(same)
                    AND same ->> '$.check' = ?2 AND (state <> 'done' OR same ->> '$.head' = ?1)
            )";
        let known =
            |db: &Connection| db.query_row(skip, (parent, name), |row| row.get::<_, bool>(0));
        if known(&self.store().open()?)? {
            return Ok(());
        }
        let title = format!(
            "{} failed on pull requests.\n",
            clipped(name, NAME_BYTES_MAX)
        );
        let why = Refusal {
            text: format!("{}\n{peers}", failure.text.trim_end()),
            tests: vec![],
        };
        let (draft, key) = self.regression(parent, &mut [], name, &why, Some(title))?;
        assert_eq!(key["check"], name.as_str());
        self.change(|db| {
            if !known(db)? && Self::blamed_jobs(db, fix)?.contains(job) {
                line::add_as(db, &draft, Some(&key.to_string()))?;
            }
            Ok(())
        })
    }

    fn retry_check(
        &self,
        fix: &mut Claimed,
        tests: Vec<String>,
        regression: bool,
    ) -> Result<Option<Vec<String>>> {
        let job = &mut fix.job;
        assert!(job.riders().is_empty());
        assert!(matches!(job.phase, Phase::Checking(_)));
        let is_final = is_refused(&tests, &job.failed, &self.flaky()?, job.tries, regression);
        let passed = if tests.is_empty() {
            vec![]
        } else {
            job.recovered(tests)
        };
        if is_final {
            return Ok(Some(passed));
        }
        let id = fix.id;
        fix.job.tries += 1;
        assert!(fix.job.tries < TRIES_MAX);
        fix.job.unpublish();
        assert!(fix.job.refused.is_some());
        fix.save(self, |db| journal::flaked(db, id, passed))?;
        Ok(None)
    }

    fn refusal(&self, fix: &mut Claimed) -> Result<Option<Failure>> {
        assert!(matches!(fix.job.phase, Phase::Checking(_)));
        let tree = fix.job.checked_tree();
        let passed = fix.job.verified_tree.as_deref();
        match self.verify_project(&fix.policy, tree, passed) {
            Ok(Some(why)) => return Ok(Some(Failure::Local(why))),
            Err(error) => {
                fix.job.left = fix.job.left.cut_off(crate::BudgetStop::cut_off(&error)?);
                if fix.job.left.is_given_up() {
                    return Ok(Some(Failure::Recheck(Outcome::Interrupted)));
                }
                fix.save(self, |_| Ok(()))?;
                return Err(error);
            }
            Ok(None) => {}
        }
        fix.job.verified_tree = Some(tree.clone());
        fix.job.left = fix.job.left.tried(None, false);
        assert_eq!(fix.job.verified_tree.as_ref(), Some(fix.job.checked_tree()));
        Ok(None)
    }

    fn publish_candidate(&self, fix: &mut Claimed, remote: &mut impl Remote) -> Result<bool> {
        assert!(matches!(fix.job.phase, Phase::Preparing));
        assert!(!fix.job.is_merged());
        let bundle = self.write_allowed(fix.id, &fix.job)?;
        let is_clear = fix.job.clear_branch(remote)?;
        ensure!(
            remote.current(&fix.policy)? == fix.job.base && is_clear,
            "base moved or remote branch already exists"
        );
        if !self.may_follow(fix)? {
            return Ok(false);
        }
        let order = Self::delivery_order(&self.store().open()?, crate::now_ms()?)?;
        let (head, group, riders) = self.stage_group(fix, remote, bundle, &order)?;
        let is_new = fix.job.refused.as_ref() != Some(&head);
        ensure!(is_new, "same refused revision");
        fix.job.refused = None;
        fix.job.group = group;
        fix.job.phase = Phase::Publishing(head.clone());
        fix.job.sent_ms = crate::now_ms()?;
        let ranks = riders.iter().map(|row| order(row.id));
        let priority = ranks.fold(order(fix.row.id), symbiote_core::accept::Priority::min);
        let ahead = fix.ahead.take();
        fix.save(self, |db| {
            if let Some(row) = ahead {
                ensure!(line::row(db, row.id)? == row, "the preceding check went on");
            }
            still_free(db, &riders)?;
            if priority.harm.0 == Severity::Critical {
                return Ok(());
            }
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS delivery_starts (
                    id INTEGER PRIMARY KEY CHECK(id = 1), starts INTEGER NOT NULL
                ) STRICT;
                INSERT INTO delivery_starts VALUES (1, 1)
                ON CONFLICT(id) DO UPDATE SET starts = starts + 1;",
            )?;
            Ok(())
        })?;
        assert_eq!(fix.row.approval()?.phase, fix.job.phase);
        remote.publish(&fix.policy, &fix.job.branch, &head)?;
        fix.job.phase = Phase::Checking(head);
        Ok(true)
    }

    fn green_head(&self, fix: &mut Claimed, main: &Main, remote: &mut impl Remote) -> Result<bool> {
        assert!(matches!(fix.job.phase, Phase::Checking(_)));
        assert!(fix.job.proven_on.is_none());
        let open = self.deliveries()?;
        let mut above: Vec<Claimed> = vec![];
        for _ in 0..open.len() {
            let last = above.last().unwrap_or(fix);
            let follows = |row: &&Row| {
                row.state == Progress::Waiting
                    && row.approval().is_ok_and(|job| {
                        job.policy == fix.job.policy
                            && job.proven_on.is_none()
                            && matches!(job.phase, Phase::Checking(_) | Phase::Publishing(_))
                            && job
                                .on
                                .as_ref()
                                .is_some_and(|on| on.matches(last.row.id, &last.job))
                    })
            };
            let Some(row) = open.iter().find(follows) else {
                break;
            };
            assert_ne!(row.id, last.row.id);
            above.push(Claimed::waiting(row)?);
        }
        if above.is_empty() {
            return Ok(false);
        }
        let mut policy = fix.policy.clone();
        for check in fix.policy.required(&policy.branch) {
            if !policy.checks.contains(check) {
                policy.checks.push(check.clone());
            }
        }
        if policy.checks.len() > CHECKS_MAX {
            return Ok(false);
        }
        for at in (0..above.len()).rev() {
            let tip = &mut above[at];
            let head = tip.job.phase.sha().context("missing tip")?.to_owned();
            if remote.checks(&policy, &tip.job.branch, &head)? != Gate::Passed {
                continue;
            }
            if remote.current(&fix.policy)? != *fix.job.parent() {
                return Ok(false);
            }
            if fix.job.on.is_some() {
                self.follow_main(fix.job.parent())?;
            }
            tip.job.phase = Phase::Checking(head);
            if self.refusal(tip)?.is_some() {
                continue;
            }
            assert!(tip.job.proven_on.is_none());
            match self.merge_candidate(fix, main, remote, &mut above[..=at]) {
                Err(error) if error.is::<Unfit>() => continue,
                result => return result.map(|_| fix.job.is_merged()),
            }
        }
        Ok(false)
    }

    fn record_merge(&self, fix: &mut Claimed, main: &Main, above: &mut [Claimed]) -> Result<()> {
        let nr = main.next_nr();
        let mut head = fix.job.landed(nr)?;
        assert_ne!(head, *fix.job.parent());
        for (index, next) in above.iter_mut().enumerate() {
            assert_eq!(next.job.parent(), &head);
            head = next.job.landed(nr + index as u32 + 1)?;
        }
        let mut rows = Vec::new();
        for one in std::iter::once(&*fix).chain(above.iter()) {
            rows.push(one.row.id);
            rows.extend(one.job.riders().iter().map(|rider| rider.row));
        }
        let at_ms = crate::now_ms()?;
        let wake = "UPDATE line SET after_ms = 0, body = json_set(body, '$.sent_ms', ?2)
            WHERE kind = 'approval' AND state = 'waiting' AND body ->> '$.on.sha' = ?1";
        fix.save(self, |db| {
            Self::save_above(db, above)?;
            Self::keep_merge(db, &rows, at_ms)?;
            let count = db.execute(wake, (head, at_ms))?;
            assert!(count <= OPEN_MAX as usize);
            Ok(())
        })
    }

    fn keep_merge(db: &Saving<'_>, rows: &[u64], at_ms: u64) -> Result<()> {
        assert!(!rows.is_empty());
        assert!(rows.len() <= OPEN_MAX as usize);
        assert!(at_ms > 0);
        let sql = "INSERT INTO merge_seen (run, at_ms) SELECT run, ?2 FROM line
            WHERE id = ?1 AND kind = 'approval' AND run IS NOT NULL
            ON CONFLICT(run) DO UPDATE SET at_ms = excluded.at_ms";
        let mut save = db.prepare(sql)?;
        for &row in rows {
            assert!(row > 0);
            let written = save.execute((row, at_ms))?;
            assert_eq!(written, 1);
        }
        Ok(())
    }

    fn save_above(db: &Saving<'_>, above: &mut [Claimed]) -> Result<()> {
        assert!(above.len() < OPEN_MAX as usize);
        for next in above {
            assert_eq!(next.row.state, Progress::Waiting);
            assert!(next.job.on.is_some());
            assert_eq!(next.job.phase.sha(), next.row.approval()?.phase.sha());
            ensure!(
                line::row(db, next.row.id)? == next.row,
                "a successor went on"
            );
            shared::rewrite(db, next.row.id, &next.job)?;
            next.row = next.changed();
        }
        Ok(())
    }

    fn merge_candidate(
        &self,
        fix: &mut Claimed,
        main: &Main,
        remote: &mut impl Remote,
        above: &mut [Claimed],
    ) -> Result<()> {
        let tip = above.last().unwrap_or(fix);
        let head = tip.job.phase.sha().context("missing candidate")?.to_owned();
        assert_eq!(tip.job.phase, Phase::Checking(head.clone()));
        assert_ne!(head, *fix.job.parent());
        assert_eq!(tip.job.verified_tree.as_ref(), Some(tip.job.checked_tree()));
        for one in std::iter::once(&*fix).chain(above.iter()) {
            assert!(one.job.proven_on.is_none());
            let sha = one.job.phase.sha().context("missing candidate")?;
            self.verify_links(one, remote, sha)?;
            if remote.branch(&one.policy, &one.job.branch)?.as_deref() != Some(sha) {
                return Ok(());
            }
        }
        ensure!(
            remote.current(&fix.policy)? == *fix.job.parent(),
            "remote moved"
        );
        self.confirm_pass(&tip.policy, tip.job.checked_tree())?;
        for one in std::iter::once(&mut *fix).chain(above.iter_mut()) {
            one.job.blocked_ms = None;
            let sha = one.job.phase.sha().context("missing candidate")?.to_owned();
            one.job.phase = Phase::Merging(sha);
        }
        let tip = above.last_mut().unwrap_or(fix);
        let (id, passed) = (tip.id, tip.job.recovered(vec![]));
        fix.save(self, |db| {
            Self::save_above(db, above)?;
            journal::flaked(db, id, passed)
        })?;
        assert_eq!(fix.row.approval()?.phase, fix.job.phase);
        if remote.merge(&fix.policy, &head)? == Merge::Refused {
            for one in std::iter::once(&mut *fix).chain(above.iter_mut()) {
                let sha = one.job.phase.sha().context("missing candidate")?.to_owned();
                one.job.phase = Phase::Checking(sha);
            }
            if !above.is_empty() {
                return fix.save(self, |db| Self::save_above(db, above));
            }
            if remote.current(&fix.policy)? != *fix.job.parent() {
                return Ok(());
            }
            if !fix.job.riders().is_empty() {
                self.release(fix, true, false)?;
                let _ = fix.job.clear_branch(remote);
                return Ok(());
            }
            fix.save(self, |_| Ok(()))?;
            bail!("GitHub refused the merge, review permissions and required checks or refuse it");
        }
        for one in std::iter::once(&*fix).chain(above.iter()).take(above.len()) {
            let _ = one.job.clear_branch(remote);
        }
        self.record_merge(fix, main, above)?;
        let _ = above.last().unwrap_or(fix).job.clear_branch(remote);
        Ok(())
    }
}

fn unexplained<'a>(
    results: &'a Checks,
    before: &Checks,
    absent: &[Absent],
) -> Vec<(&'a String, &'a Refusal)> {
    assert!(absent.iter().all(|job| job.peers.is_some()));
    let shared = |at| absent.iter().any(|job| job.position == at);
    let found: Vec<_> = results
        .failed
        .iter()
        .enumerate()
        .filter(|(at, (name, _))| !before.failed.contains_key(*name) && !shared(*at))
        .map(|(_, failed)| failed)
        .collect();
    assert!(found.len() <= results.failed.len());
    found
}

fn remote_failure(
    before: &Checks,
    failures: Vec<(&String, &Refusal)>,
    regression: bool,
) -> Failure {
    let mut told = Refusal::default();
    for (name, why) in failures {
        assert!(!name.is_empty());
        assert_eq!(before.regressed(name, why), regression);
        let old = before.failed.get(name);
        let fresh = |test: &&String| old.is_none_or(|f| !f.tests.contains(test));
        told.tests.extend(why.tests.iter().filter(fresh).cloned());
        told.text += &format!("{name}:\n{}\n\n", why.text);
    }
    told.text.truncate(told.text.trim_end().len());
    Failure::Remote(told, regression)
}

fn compare(
    remote: &mut impl Remote,
    policy: &Policy,
    branch: &str,
    head: &str,
    base: Option<&str>,
) -> Result<(Checks, Checks)> {
    assert!(!branch.is_empty());
    assert_ne!(base, Some(head));
    let now = remote.results(policy, branch, head, None)?;
    let before = match base {
        Some(at) if !now.failed.is_empty() => {
            remote.results(policy, &policy.branch, at, Some(&now))?
        }
        _ => Checks::default(),
    };
    Ok((now, before))
}

fn failed_jobs(checks: &Checks, parent: Option<&Checks>) -> Vec<Value> {
    let describe = |(name, failure): (&String, &Refusal)| {
        assert!(!name.trim().is_empty());
        let fingerprint = if failure.tests.is_empty() {
            (!failure.text.is_empty()).then(|| journal::fingerprint(name, &failure.text))
        } else {
            let mut digest = Sha256::new();
            for test in &failure.tests {
                digest.update((test.len() as u64).to_be_bytes());
                digest.update(test);
            }
            Some(format!("{:x}", digest.finalize()))
        };
        let label = symbiote_core::clipped(name, NAME_BYTES_MAX);
        let mut job = json!({"name":label,"fingerprint":fingerprint});
        if let Some(before) = parent {
            let status = if before.failed.contains_key(name) {
                "failed"
            } else if before.passed.contains(name) {
                "passed"
            } else if before.lacks(name) {
                "absent"
            } else {
                "unknown"
            };
            let regression = before.regressed(name, failure);
            assert!(!regression || status != "unknown");
            assert!(!regression || status != "absent");
            job["parent_status"] = json!(status);
            job["regression"] = json!(regression);
        }
        job
    };
    let failed = checks.failed.iter().take(CHECKS_MAX).map(describe);
    let jobs: Vec<_> = failed.collect();
    assert_eq!(jobs.len(), checks.failed.len().min(CHECKS_MAX));
    jobs
}
