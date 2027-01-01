use super::{evidence::has_shown, turn::Claimed, turn::Step as Turn, turn::is_next, *};
use crate::{
    BudgetStop, Origin, Plan, Sheet, Snapshot, Trace, Workers,
    journal::Stage,
    learning::FILES_PER_REPAIR,
    round::{case::Case, list::split},
    talk,
};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::pile::Listed;
use symbiote_core::{
    Action, Candidate, Reply, Step,
    accept::{Next, recheck, rest_ms},
    reproduced,
};

pub(super) const LISTED: &str = "WITH members AS (
    SELECT value AS member FROM run, json_each(
        coalesce(proof -> '$.candidate.proof.rest', proof -> '$.proof.rest'))
    WHERE run.id = ?1)
    SELECT member -> '$.target' FROM members
    UNION SELECT json_quote(value) FROM members
        JOIN run ON run.id = member ->> '$.run', json_each(run.record, '$.companions')";
const CAUSE_TEXT_BYTES_MAX: usize = 1024;
const CAUSE_BYTES_MAX: usize = 128 * 1024;
const _: () = {
    assert!(CAUSE_TEXT_BYTES_MAX > 0);
    assert!(
        CAUSE_BYTES_MAX >= symbiote_core::pile::LISTED_MAX * 2 * CAUSE_TEXT_BYTES_MAX * 6 + 1024
    );
};

pub struct Recheck {
    pub(crate) action: Action,
    fix: Claimed,
    ticket: Ticket,
    head: String,
}

pub(super) type Changes = BTreeMap<[String; 2], Result<String>>;

fn recheck_rank(row: &Row) -> (bool, bool) {
    let job = row.approval().expect("a ready approval");
    assert!(job.left.id > 0);
    assert!(!job.is_merged());
    let checking = matches!(job.phase, Phase::Checking(_));
    let retry = job.tries > 0 || job.batch.is_some();
    (!checking, retry)
}

impl Approval {
    pub(super) fn can_recheck_early(&self, now_ms: u64) -> bool {
        assert_eq!(self.phase, Phase::Preparing);
        assert!(self.left.id > 0);
        !self.split && self.parts.is_empty() && !self.left.is_given_up() && self.left.is_due(now_ms)
    }
}

type Parts = Vec<(usize, String)>;

struct Rebase {
    cut: Option<(Candidate, Parts)>,
    plan: Plan,
    snapshot: Snapshot,
    candidate: Candidate,
    paths: Vec<String>,
    tree: String,
    finders: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Companions {
    pub(crate) paths: BTreeMap<u64, Vec<String>>,
    touched: bool,
    split: bool,
}

impl Companions {
    pub(crate) fn save(mut self, db: &Saving<'_>, lead: &mut Trace, rest: &[Listed]) -> Result<()> {
        lead.companions = self.paths.remove(&lead.run.id).expect("lead plan");
        for one in rest {
            if let Some(paths) = self.paths.remove(&one.run) {
                assert_ne!(one.run, lead.run.id);
                journal::update(db, one.run, |trace| {
                    assert_eq!(trace.run.target, one.target);
                    trace.companions = paths;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}

impl Repo {
    pub(crate) fn companions(
        &self,
        plan: &Plan,
        id: u64,
        runs: impl Iterator<Item = u64>,
        job: Option<&Approval>,
    ) -> Result<Companions> {
        let mut changes = Changes::new();
        let mut all = Companions::default();
        for run in std::iter::once(id).chain(runs.filter(|run| *run != id)) {
            let mut trace = self.trace(run)?.context("missing trace")?;
            let other;
            let own = if run == id {
                plan
            } else {
                let inventory = self.discover_base(plan.base.clone(), trace.runtime)?;
                other = self.plan_for_run(inventory, &trace, None, None);
                let Ok(own) = &other else {
                    all.split = true;
                    continue;
                };
                own
            };
            assert_eq!(trace.run.target, own.target);
            assert_eq!(own.base, plan.base);
            let before = trace.companions.len();
            let planned = own.companions.iter().map(|file| file.path.clone());
            trace.companions.extend(planned);
            let old = std::mem::replace(&mut trace.run.base, plan.base.clone());
            let from = job.map_or(&old.head, |job| &job.base);
            let mut moved = BTreeSet::new();
            if *from != plan.base.head {
                moved = self.changed_paths(&trace, from, &mut changes)?;
                all.touched |= !moved.is_empty();
            }
            if let Some(on) = job.and_then(|job| job.proven_on.as_deref()) {
                moved.extend(self.changed_paths(&trace, on, &mut changes)?);
            }
            let mut paths = trace.companions.split_off(before);
            for path in &trace.companions {
                if *path != own.target && moved.contains(path) && !paths.contains(path) {
                    paths.push(path.clone());
                }
            }
            all.split |= paths.len() >= FILES_PER_REPAIR;
            paths.truncate(FILES_PER_REPAIR - 1);
            all.paths.insert(run, paths);
        }
        Ok(all)
    }

    pub(super) fn follow_main(&self, head: &str) -> Result<()> {
        assert!(sha(head));
        if !self.has(head, "HEAD") && self.upstream.is_some() && self.clean()? {
            self.refresh()?;
        }
        Ok(())
    }

    pub(super) fn rebase_delivery(&self, fix: &mut Claimed, current: &str) -> Result<bool> {
        assert_eq!(fix.job.phase, Phase::Preparing);
        assert_ne!(fix.job.base, current);
        assert!(!fix.job.is_merged());
        self.follow_main(current)?;
        let trace = self.trace(fix.id)?.context("missing trace")?;
        ensure!(fix.job.matches_run(&trace.run), "stale queue identity");
        let rebase = self.prepare_rebase(&trace, vec![])?;
        let is_same = self.base()?.head == current;
        ensure!(is_same, "the default branch moved again");
        let Some(rebase) = rebase else {
            return Ok(false);
        };
        rebase.publish(self, fix, &trace, false)?;
        assert_eq!(fix.job.base, current);
        Ok(true)
    }

    pub(super) fn part_delivery(&self, fix: &mut Claimed, told: &Refusal) -> Result<bool> {
        assert!(fix.job.riders().is_empty());
        assert!(!fix.job.is_merged());
        let Some(whole) = self.read(crate::round::list::CHUNK, [fix.id])?.pop() else {
            return Ok(false);
        };
        let trace = self.trace(fix.id)?.context("missing trace")?;
        if fix.job.left.is_given_up() || trace.is_full() {
            return Ok(false);
        }
        let last = trace.last_recheck(fix.job.rechecked_after);
        let mut parts = std::mem::take(&mut fix.job.parts);
        let separate =
            parts.is_empty() || matches!(last, Some((Action::Verify, Some(false) | None)));
        if separate {
            let named = parts.iter().map(|(nr, _)| *nr).collect();
            parts = told.partition(&whole, named);
        } else if parts.iter().any(|(nr, _)| *nr == 0) {
            return Ok(false);
        }
        let Some(left) = self.prepare_rebase(&trace, parts)? else {
            return Ok(false);
        };
        fix.job.unpublish();
        if separate {
            fix.job.batch = Some(fix.row.id);
        }
        left.publish(self, fix, &trace, separate)?;
        assert!(fix.job.split && fix.job.proven_on.is_some());
        Ok(true)
    }

    pub fn is_recheck_due(&self, now_ms: u64) -> bool {
        assert!(now_ms > 0);
        let next = self.next_recheck(now_ms, [true, true], &|_| false);
        let Ok(Some((_, _, _, action))) = next else {
            return false;
        };
        assert!(action.is_check() || action == Action::Review);
        true
    }

    pub fn is_check_recheck_due(&self, now_ms: u64) -> bool {
        assert!(now_ms > 0);
        let next = self.next_recheck(now_ms, [true, false], &|_| false);
        let Ok(Some((_, _, _, action))) = next else {
            return false;
        };
        assert!(action.is_check());
        true
    }

    pub fn take_recheck(
        &self,
        now_ms: u64,
        can_ask: bool,
        is_out: &impl Fn(&u64) -> bool,
    ) -> Option<Recheck> {
        assert!(now_ms > 0);
        let check = self.take_check(now_ms, [true, can_ask], is_out);
        assert!(can_ask || check.as_ref().is_none_or(|fix| fix.action.is_check()));
        check
    }

    pub fn take_check(
        &self,
        now_ms: u64,
        may: [bool; 2],
        is_out: &impl Fn(&u64) -> bool,
    ) -> Option<Recheck> {
        let taken = self.next_recheck(now_ms, may, is_out).and_then(|next| {
            let Some((ticket, row, head, action)) = next else {
                return Ok(None);
            };
            let fix = self.claim(&ticket, now_ms, Some(&row))?;
            assert_eq!(fix.id, ticket.id);
            assert!(may[usize::from(action == Action::Review)]);
            Ok(Some(Recheck {
                fix,
                ticket,
                head,
                action,
            }))
        });
        taken.unwrap_or_else(|error| {
            eprintln!("Left a moved fix for later: {error:#}");
            None
        })
    }

    fn next_recheck(
        &self,
        now_ms: u64,
        may: [bool; 2],
        is_out: &impl Fn(&u64) -> bool,
    ) -> Result<Option<(Ticket, Row, String, Action)>> {
        let (open, real_ms) = (self.deliveries()?, crate::now_ms()?);
        if open.is_empty() || self.is_paused()? {
            return Ok(None);
        }
        let base = self.base()?;
        let held = carried(&open);
        let checking = |job: &Approval| matches!(job.phase, Phase::Checking(_));
        let pushed = open.iter().flat_map(Row::approval).any(checking);
        let is_due = |row: &&Row| {
            let Ok(job) = row.approval() else {
                return false;
            };
            if row.state != Progress::Waiting
                || row.run.as_ref().is_some_and(is_out)
                || job.blocked_ms.is_some()
            {
                return false;
            }
            if checking(job) {
                return job.proven_on.is_some()
                    && job.left.is_due(real_ms)
                    && is_next(&open, row.id, now_ms);
            }
            job.phase == Phase::Preparing
                && (job.proven_on.is_some() || job.base != base.head)
                && (pushed || row.after_ms <= now_ms)
                && !held.contains(&row.id)
                && job.can_recheck_early(real_ms)
        };
        let mut ready: Vec<_> = open.iter().filter(is_due).collect();
        if ready.len() > 1 {
            let order = Self::delivery_order(&self.store().open()?, now_ms)?;
            ready.sort_by_key(|row| (recheck_rank(row), order(row.id), row.id));
        }
        assert!(ready.len() <= open.len());
        let mut changes = Changes::new();
        let sending = if pushed || ready.is_empty() {
            None
        } else {
            self.sending(&open, now_ms, is_out, &mut changes)?
        };
        let mut missed = BTreeSet::new();
        for row in ready.into_iter().filter(|row| row.run != sending) {
            let job = row.approval()?;
            if missed.contains(&job.base) {
                continue;
            }
            let Ok(Some((ticket, action))) = self.recheck_of(job, Some(&base), &mut changes) else {
                continue;
            };
            assert_eq!(row.run, Some(ticket.id));
            assert_eq!(row.state, Progress::Waiting);
            if !self.has_seat(&ticket, action, may, checking(job))? {
                continue;
            }
            if job.base != base.head && !self.has(&job.base, &base.head) {
                missed.insert(&job.base);
                continue;
            }
            assert_ne!(sending, Some(ticket.id));
            return Ok(Some((ticket, row.clone(), base.head, action)));
        }
        Ok(None)
    }

    fn has_seat(
        &self,
        ticket: &Ticket,
        action: Action,
        [can_check, can_ask]: [bool; 2],
        pushed: bool,
    ) -> Result<bool> {
        assert!(ticket.id > 0);
        if action == Action::Review {
            return Ok(can_ask && (pushed || Self::seats(&self.moment("HEAD")?)?.has(action)));
        }
        assert!(matches!(action, Action::Prove | Action::Verify));
        if !can_check {
            return Ok(false);
        }
        if Self::seats(&self.moment("HEAD")?)?.has(action) {
            return Ok(true);
        }
        let Some(bug) = ticket.bug else {
            return Ok(false);
        };
        let row = self.row(bug)?;
        let bug = row.bug()?;
        Ok(bug.update.is_some() || bug.severity() == Some(symbiote_core::Severity::Critical))
    }

    pub(super) fn recheck_of(
        &self,
        job: &Approval,
        base: Option<&crate::Base>,
        changes: &mut Changes,
    ) -> Result<Option<(Ticket, Action)>> {
        assert!(!job.is_merged());
        assert!(job.proven_on.is_some() || base.is_some_and(|b| b.head != job.base));
        let moved = base.filter(|b| b.head != job.base);
        if moved.is_some() && job.phase != Phase::Preparing || job.policy != Some(self.binding()?) {
            return Ok(None);
        }
        let trace = self.trace(job.left.id)?.context("missing trace")?;
        ensure!(job.matches_run(&trace.run), "stale queue identity");
        if job.phase == Phase::Preparing && self.is_update(&trace)? {
            return Ok(None);
        }
        let touched = if let Some(base) = moved {
            if base.branch != trace.run.base.branch || !trace.clean_suite() {
                return Ok(None);
            }
            !self.changed_paths(&trace, &base.head, changes)?.is_empty()
        } else {
            false
        };
        let action = if job.proven_on.is_some() {
            let step = self.check_step(&trace, job, changes)?;
            step.and_then(|step| step.action())
                .map(|a| if touched { Action::Prove } else { a })
        } else {
            if !touched && job.failure.is_some() {
                return Ok(None);
            }
            Step::after_recheck(self.sealed(&trace)?.0, None, touched).action()
        };
        match action {
            Some(a @ (Action::Prove | Action::Verify | Action::Review)) => Ok(Some((trace.run, a))),
            _ => Ok(None),
        }
    }

    pub(super) fn recheck_step(&self, trace: &Trace, job: &Approval) -> Result<Option<Step>> {
        self.check_step(trace, job, &mut Changes::new())
    }

    fn check_step(
        &self,
        trace: &Trace,
        job: &Approval,
        changes: &mut Changes,
    ) -> Result<Option<Step>> {
        assert!(job.matches_run(&trace.run));
        assert!(!job.is_merged());
        if !job.parts.is_empty() || trace.project_refusal(job.rechecked_after).is_some() {
            return Ok(Some(Step::Stop(Outcome::Rejected)));
        }
        let earlier = job.proven_on.as_deref().context("nothing to prove again")?;
        assert!(job.split || earlier != job.base);
        let (mut fix, _) = self.sealed(trace)?;
        let after = job.rechecked_after;
        let proof = trace.rechecks(after).find(|s| s.action == Action::Prove);
        let proof = proof.filter(|stage| stage.result == "reproduced");
        crate::round::list::refresh(&mut fix, &job.changed_proofs)?;
        let mut review = job.split || !job.changed_proofs.is_empty();
        match (&job.failure, proof) {
            (None, None) => {}
            (Some(failure), Some(proof)) if has_shown(&proof.meter, failure) => {
                review |= *failure != fix.proof.failure;
                fix.proof.failure.clone_from(failure);
            }
            _ => return Err(Unfit(trace.run.id).into()),
        }
        let last = trace.last_recheck(after);
        let mut attempts = trace.rechecks(after);
        let latest = attempts.next();
        let failed_guard = latest.is_some_and(|s| {
            s.action == Action::Verify && s.meter.guards.values().any(|label| label == "failed")
        });
        let previous = attempts.next();
        let repeated = previous.is_some_and(|s| Some(s.action) == last.map(|l| l.0));
        assert!(!trace.changed.is_empty());
        let touched = job.split || !self.changed_paths(trace, earlier, changes)?.is_empty();
        let proven = proof.is_some() || fix.proof.update.is_some();
        let verified = previous.is_some_and(|s| s.action == Action::Verify && s.result == "passed");
        let last = match last {
            Some((Action::Review, Some(true))) if touched && !(proven && verified) => None,
            Some((Action::Verify, Some(true))) if touched && !proven => None,
            _ => last,
        };
        let has_checks = |policy: &Policy| !policy.checks.is_empty();
        let is_checked = job.policy.as_ref().is_some_and(has_checks);
        let step = match last {
            None if fix.proof.update.is_some() && !is_checked => Some(Step::Verify(fix)),
            _ => recheck(fix, last, touched, review, failed_guard, repeated),
        };
        let Some(step) = step else {
            return Ok(None);
        };
        let is_ended = matches!(step, Step::Stop(_) | Step::Publish(_));
        if !is_ended && (trace.is_full() || job.left.is_given_up()) {
            let attempt = trace.prior_attempts.last();
            let last = attempt.and_then(|s| s.meter.verified.as_deref());
            let end = if matches!(last, Some(Verified::Broken)) {
                Outcome::Interrupted
            } else {
                Outcome::Stale
            };
            return Ok(Some(Step::Stop(end)));
        }
        if matches!(step, Step::Verify(_)) && trace.exhausted_verification() {
            return Ok(Some(Step::Stop(Outcome::Interrupted)));
        }
        Ok(Some(step))
    }

    pub(super) fn rechecked(
        &self,
        fix: &mut Claimed,
        trace: &Trace,
        proven: &Candidate,
    ) -> Result<()> {
        assert!(!fix.job.is_merged());
        assert!(fix.job.proven_on.is_some());
        let after = fix.job.rechecked_after;
        assert!(after > 0);
        fix.job.proven_on = None;
        fix.job.split = false;
        fix.job.changed_proofs.clear();
        fix.save(self, |db| {
            record(db, &trace.run, proven, |t| {
                replace_evidence(t, after);
                Ok(())
            })
        })
    }

    pub(super) fn keeps_proof(&self, trace: &Trace, base: &str) -> Result<bool> {
        assert!(sha(base));
        assert_ne!(trace.run.base.head, base);
        Ok(self.moved(trace, base)?.is_empty())
    }

    pub(super) fn is_tested(&self, trace: &Trace) -> Result<bool> {
        assert!(!trace.changed.is_empty());
        assert!(trace.run.proposal.is_some());
        Ok(self.sealed(trace)?.0.edit.is_tested())
    }

    pub(crate) fn moved(&self, trace: &Trace, earlier: &str) -> Result<BTreeSet<String>> {
        self.changed_paths(trace, earlier, &mut Changes::new())
    }

    fn changed_paths(
        &self,
        trace: &Trace,
        earlier: &str,
        changes: &mut Changes,
    ) -> Result<BTreeSet<String>> {
        let base = &trace.run.base.head;
        assert!(sha(earlier));
        assert!(sha(base));
        let mut key = [earlier.to_owned(), base.clone()];
        key.sort_unstable();
        let diff = changes.entry(key).or_insert_with(|| {
            self.git(&["diff", "--name-only", "--no-renames", "-z", earlier, base])
        });
        let diff = diff.as_ref().map_err(|why| anyhow::anyhow!("{why:#}"))?;
        let listed = self.read::<String>(LISTED, [trace.run.id])?;
        let own = trace.changed.iter().chain(&trace.companions).chain(&listed);
        let own: BTreeSet<_> = own.chain([&trace.run.target]).collect();
        let moved = diff.split_terminator('\0').map(str::to_owned);
        let moved: BTreeSet<_> = moved.filter(|path| own.contains(path)).collect();
        assert!(moved.len() <= own.len());
        assert!(moved.iter().all(|path| !path.is_empty()));
        Ok(moved)
    }

    pub(super) fn sealed(&self, trace: &Trace) -> Result<(Candidate, Vec<String>)> {
        let sql = "SELECT proof -> '$.candidate' FROM run WHERE id = ?1 AND proof IS NOT NULL";
        let known = self
            .read::<Value>(sql, [trace.run.id])?
            .pop()
            .unwrap_or_default();
        let mut finders = self.finders(trace)?;
        validate(self, trace, &known, &finders).context(Unfit(trace.run.id))?;
        let fix: Candidate = serde_json::from_value(known).context("missing candidate")?;
        for one in &fix.proof.rest {
            finders.extend(self.finders(&self.trace(one.run)?.context("missing trace")?)?);
        }
        assert_eq!(trace.outcome, Some(Outcome::Ready));
        assert!(finders.iter().all(|model| !model.is_empty()));
        Ok((fix, finders))
    }

    fn prepare_rebase(&self, trace: &Trace, mut parts: Parts) -> Result<Option<Rebase>> {
        let (mut candidate, finders) = self.sealed(trace)?;
        let full_inv = self.proposal_inventory(trace)?;
        if full_inv.guidance.proposals_only {
            return Ok(None);
        }
        let claim = Some(&candidate.proof.claim);
        let Ok(mut plan) = self.plan_for_run(full_inv, trace, claim, None) else {
            return Ok(None);
        };
        if !candidate.proof.rest.is_empty()
            && let Some(bug) = trace.run.bug
            && self.rule_for(&plan, bug, false)?.is_none()
        {
            return Ok(None);
        }
        if plan.base != trace.run.base {
            let gone = self.rules_of(&mut plan, &candidate.proof.rest)?;
            parts.extend(gone.into_iter().map(|nr| (nr, "Rule changed".into())));
        }
        let mut cut = None;
        if !parts.is_empty() {
            let refused: Vec<_> = parts.iter().map(|(nr, _)| *nr).collect();
            let Some(left) = candidate.part(&refused) else {
                return Ok(None);
            };
            cut = Some((candidate, parts));
            candidate = left;
        }
        assert_eq!(Some(plan.recipe.runtime), trace.runtime);
        assert!(!plan.proposals_only);
        let snapshot = match self.snapshot(&plan) {
            Err(_) if plan.undo.is_some() => return Ok(None),
            taken => taken?,
        };
        if let Some(change) = &candidate.proof.update {
            let (manifest, lockfile) = (&change.update.manifest, &change.update.lockfile);
            let (from, to) = (&trace.run.base.head, &plan.base.head);
            let diff = ["diff", "--name-only", from, to, "--", manifest, lockfile];
            let paths = self.git(&[&["--literal-pathspecs"], &diff[..]].concat())?;
            if !paths.is_empty() {
                return Ok(None);
            }
        }
        let installed = candidate.proof.update.as_deref().map_or(Ok(()), |change| {
            let done = snapshot.install(&mut plan, (change, &candidate.edit));
            done.map_err(|why| format!("{why:#}"))
        });
        let tested = installed.and_then(|()| snapshot.kept_tests(&plan, &candidate.edit));
        let changes = match tested.and_then(|_| snapshot.try_patched(&plan, &candidate.edit)) {
            Ok(changes) => changes,
            Err(why) => {
                eprintln!("Run {} no longer fits main: {why}", trace.run.id);
                return Ok(None);
            }
        };
        assert!(!changes.is_empty());
        assert!(changes.len() <= plan.files_max(candidate.edit.bugs()));
        let paths = snapshot.changed(&changes);
        let tree = self.stage_tree(&plan.base.head, &changes)?;
        Ok(Some(Rebase {
            cut,
            plan,
            snapshot,
            candidate,
            paths,
            tree,
            finders,
        }))
    }
}

impl Recheck {
    pub fn run(self, repo: &Repo, workers: &mut impl Workers) -> Result<Result<()>> {
        let mut fix = self.fix;
        assert_eq!(fix.id, self.ticket.id);
        assert!(!fix.job.is_merged());
        let done = fix.prove_again(repo, workers, &self.head);
        if let Err(error) = &done {
            fix.job = fix.row.approval()?.clone();
            let (left, now_ms) = (&mut fix.job.left, crate::now_ms()?);
            if error.is::<Unfit>() {
                *left = left.cut_off(CutOff::Unfit);
                assert!(left.is_given_up());
            }
            left.after_ms = left.after_ms.max(now_ms + rest_ms(None));
            fix.row = fix.changed();
        }
        let done = done.map(|()| Turn::Rests(Next::Rebase, Gate::Running));
        repo.give_back(fix, &done)?;
        Ok(done.map(drop))
    }

    pub(crate) fn work(self, repo: &Repo, workers: &mut impl Workers) -> Result<Record> {
        let ticket = self.ticket.clone();
        assert!(ticket.proposal.is_some());
        assert_eq!(ticket.id, self.id());
        let outcome = self.run(repo, workers)?.map_or_else(
            |error| {
                eprintln!("Could not check run {} again: {error:#}", ticket.id);
                Outcome::Interrupted
            },
            |()| Outcome::Ready,
        );
        Ok(Record { ticket, outcome })
    }

    pub(crate) fn id(&self) -> u64 {
        assert!(self.fix.id > 0);
        assert_eq!(self.fix.id, self.ticket.id);
        self.fix.id
    }
}

impl Claimed {
    fn prove_again(&mut self, repo: &Repo, workers: &mut impl Workers, head: &str) -> Result<()> {
        assert_eq!(self.row.state, Progress::Taken);
        if self.job.base != head {
            assert_eq!(self.job.phase, Phase::Preparing);
            ensure!(!repo.is_paused()?, "paused");
            ensure!(repo.base()?.head == head, "main moved again");
            ensure!(repo.rebase_delivery(self, head)?, Unfit(self.id));
        }
        let trace = repo.trace(self.id)?.context("missing trace")?;
        ensure!(self.job.matches_run(&trace.run), "stale queue identity");
        let step = repo.recheck_step(&trace, &self.job)?;
        let step = step.context("main has to move first")?;
        if matches!(step, Step::Publish(_) | Step::Stop(_)) {
            return Ok(());
        }
        assert_eq!(trace.run.id, self.id);
        let rebase = repo.prepare_rebase(&trace, vec![])?;
        ensure!(repo.base()?.head == self.job.base, "main moved again");
        let same = rebase.filter(|rebase| rebase.tree == self.job.tree);
        let mut same = same.context(Unfit(self.id))?;
        let overlap = if matches!(step, Step::Review(_)) {
            let gone = repo.rules_of(&mut same.plan, step.rest())?;
            if !gone.is_empty() {
                self.job.parts = gone
                    .into_iter()
                    .map(|nr| (nr, "Rule changed".into()))
                    .collect();
                return self.save(repo, |_| Ok(()));
            }
            same.plan.standings.graded(step.severity());
            same.plan.standings.pressed(workers.need());
            self.job
                .proven_on
                .as_deref()
                .and_then(|on| repo.moved(&trace, on).ok())
                .map(|paths| !paths.is_empty())
        } else {
            None
        };
        same.attempt(repo, self, (&trace, step, overlap), workers)
    }
}

impl Rebase {
    fn check_sheet(
        &self,
        repo: &Repo,
        trace: &Trace,
        step: &Step,
        job: &Approval,
    ) -> Result<Sheet> {
        assert!(trace.run.proposal.is_some());
        assert_eq!(trace.run.id, job.left.id);
        if matches!(step, Step::Verify(_)) {
            return Ok(Sheet {
                fast: !job.split
                    || job
                        .policy
                        .as_ref()
                        .is_some_and(|policy| policy.automatic && !policy.checks.is_empty()),
                proves_again: !step.rest().is_empty(),
                changed_proofs: Some(vec![]),
                known: repo.known_on(&self.plan)?,
                ..Default::default()
            });
        }
        if !matches!(step, Step::Review(_)) {
            return Ok(Sheet::default());
        }
        let writers = repo.authors(trace, step.rest())?;
        assert!(!writers.is_empty());
        let case = Case::saved(&repo.store().open()?, trace.run.id)?;
        Ok(Sheet {
            tests: case.unwrap_or_default().tests(),
            exclude_models: [&self.finders[..], &writers].concat(),
            writers,
            asks_twice: step.asks_twice(trace.run.bug),
            ..Default::default()
        })
    }

    fn attempt(
        &self,
        repo: &Repo,
        moved: &mut Claimed,
        (trace, step, overlap): (&Trace, Step, Option<bool>),
        workers: &mut impl Workers,
    ) -> Result<()> {
        let (run, action) = (&trace.run, step.action());
        let action = action.filter(|action| *action != Action::Publish);
        let action = action.context("nothing left to check")?;
        assert!(!matches!(action, Action::Judge | Action::Repair));
        assert_eq!(run.target, self.plan.target);
        assert_eq!((moved.id, moved.job.left.id), (run.id, run.id));
        assert!(moved.job.proven_on.is_some());
        let mut sheet = self.check_sheet(repo, trace, &step, &moved.job)?;
        let mut reading = repo.brief(trace, &step, &self.plan, &mut sheet)?;
        assert!(sheet.meter.is_idle());
        repo.change(|db| {
            ensure!(!repo.is_paused()?, "paused");
            line::write(db, &moved.row, None)?;
            journal::update(db, run.id, |trace| {
                let attempt = (run.id, trace.begin_late(action)?);
                let step = (&step, trace.stages.len(), &self.plan);
                sheet.origin = Some(Origin::new(repo, attempt, step));
                Ok(())
            })?;
            self.keep_cause(db, (&step, overlap), &moved.job, sheet.origin.as_ref())
        })?;
        assert!(sheet.origin.is_some());
        let task = (&step, &self.plan, &mut sheet);
        let gate = (Some(&moved.policy), Some(&mut moved.job));
        let reply = self.snapshot.execute(workers, task, gate);
        assert!(!sheet.fast || sheet.baseline_observed.is_none() || self.plan.installed.is_some());
        reading.observe(&self.plan, &self.snapshot, &sheet);
        let refused = std::mem::take(&mut sheet.refused).into_iter();
        let refused = refused.filter(|_| action == Action::Review || !step.rest().is_empty());
        moved.job.parts = refused.map(|(nr, _, why)| (nr, why)).collect();
        let lost = reply.as_ref().err().map(BudgetStop::cut_off);
        let job = &mut moved.job;
        let idle = sheet.meter.is_idle() && sheet.meter.verified.is_none();
        job.left = job.left.tried(lost.transpose()?, idle);
        if sheet.shared.is_some() && reply.is_ok() && matches!(job.phase, Phase::Checking(_)) {
            job.blocked_ms = Some(crate::now_ms()?);
        }
        if let Ok(Reply::Prove(probes)) = &reply {
            job.failure = reproduced(probes).map(str::to_owned);
        }
        let told = match &reply {
            Ok(Reply::Review(false)) if action == Action::Review => {
                refusals(run.id, &step, &job.parts, &sheet)
            }
            _ => vec![],
        };
        moved.save(repo, |db| {
            crate::state::measured(db, &self.plan, &mut sheet)?;
            reading.save(db, &sheet)?;
            Case::keep(db, &step, &told, &mut sheet.shown)?;
            let over = std::mem::take(&mut sheet.over);
            journal::update(db, run.id, |trace| {
                trace.rechecked(&self.plan.base.head, sheet, reply.as_ref())
            })?;
            if reply.is_ok() {
                talk::forget(db, run.id, "*")?;
            }
            talk::over(db, run.id, &over)
        })?;
        let is_own = step.advance(reply?).is_ok();
        ensure!(is_own, "reply belongs to another stage");
        Ok(())
    }

    fn keep_cause(
        &self,
        db: &Saving<'_>,
        (step, overlap): (&Step, Option<bool>),
        job: &Approval,
        origin: Option<&Origin>,
    ) -> Result<()> {
        if !matches!(step, Step::Review(_)) {
            return Ok(());
        }
        let origin = origin.context("missing review origin")?;
        assert!(origin.run > 0);
        assert!(origin.attempt > 0);
        let mut truncated = false;
        let before = self.candidate.proof.failure.as_str();
        let lead = job
            .failure
            .as_deref()
            .filter(|after| *after != before)
            .map(|after| {
                truncated |=
                    before.len() > CAUSE_TEXT_BYTES_MAX || after.len() > CAUSE_TEXT_BYTES_MAX;
                [
                    symbiote_core::clipped(before, CAUSE_TEXT_BYTES_MAX),
                    symbiote_core::clipped(after, CAUSE_TEXT_BYTES_MAX),
                ]
            });
        let rest = &self.candidate.proof.rest;
        assert!(job.changed_proofs.len() <= rest.len());
        let mut members = Vec::with_capacity(job.changed_proofs.len());
        for (at, after) in &job.changed_proofs {
            let one = rest.get(*at).context("missing listed proof")?;
            let old = one.proof.failure.as_str();
            truncated |= old.len() > CAUSE_TEXT_BYTES_MAX || after.len() > CAUSE_TEXT_BYTES_MAX;
            members.push((
                *at,
                symbiote_core::clipped(old, CAUSE_TEXT_BYTES_MAX),
                symbiote_core::clipped(after, CAUSE_TEXT_BYTES_MAX),
            ));
        }
        assert!(job.split || lead.is_some() || !members.is_empty());
        let why = serde_json::json!({
            "split": job.split,
            "overlap": overlap,
            "truncated": truncated,
            "lead": lead,
            "members": members,
        });
        let why = crate::database::record(&why, CAUSE_BYTES_MAX)?;
        let sql = "INSERT INTO review_again (run, at_ms, why) VALUES (?1, ?2, ?3)";
        let written = db.execute(sql, (origin.run, origin.attempt, why))?;
        assert_eq!(written, 1);
        Ok(())
    }

    fn publish(self, repo: &Repo, fix: &mut Claimed, trace: &Trace, apart: bool) -> Result<()> {
        let (id, job) = (fix.id, &mut fix.job);
        assert_eq!(id, trace.run.id);
        assert_eq!(trace.run.target, self.plan.target);
        let base = &self.plan.base;
        let made_ms = trace.started_ms;
        let (branch, commit) = repo.publish_tree(base, &self.tree, &self.paths[0], id, made_ms)?;
        ensure!(
            repo.base()? == *base && repo.binding()? == fix.policy,
            "base or policy changed"
        );
        let mut ticket = trace.run.clone();
        ticket.base = base.clone();
        ticket.proposal = Some(crate::Proposal {
            title: self.candidate.proof.claim.title.clone(),
            branch: branch.clone(),
            commit: commit.clone(),
        });
        let after = job.rechecked_after;
        let last = trace.last_recheck(after);
        let rest = &self.candidate.proof.rest;
        let runs = rest.iter().map(|one| one.run);
        let companions = repo.companions(&self.plan, id, runs, Some(job))?;
        job.split |= self.cut.is_some() || companions.split;
        let keep = !job.split
            && self.candidate.proof.update.is_none()
            && job.proven_on.as_ref() != Some(&base.head)
            && job.failure.is_some()
            && (job.proven_on.is_none() || matches!(last, Some((_, Some(true)))))
            && !companions.touched;
        let earlier = std::mem::replace(&mut job.base, base.head.clone());
        let earlier = job.proven_on.take().or((!keep).then_some(earlier));
        job.proven_on = earlier.filter(|on| job.split || *on != job.base);
        job.refused.take_if(|head| *head == job.base);
        if !keep {
            job.rechecked_after = trace.latest();
            job.failure = None;
            job.changed_proofs.clear();
            job.left = job.left.tried(None, false);
        }
        assert!(job.rechecked_after > 0);
        (job.commit, job.branch) = (commit, branch);
        job.tree.clone_from(&self.tree);
        job.phase = Phase::Preparing;
        assert!(job.matches_run(&ticket));
        assert!(job.split || job.proven_on.as_ref() != Some(&job.base));
        fix.save(repo, |db| {
            record(db, &ticket, &self.candidate, |t| {
                if let Some((whole, parts)) = &self.cut {
                    split(db, t, whole, parts, (!apart).then_some(after))?;
                }
                t.changed.clone_from(&self.paths);
                companions.save(db, t, rest)
            })
        })
    }
}

fn record(
    db: &Saving<'_>,
    ticket: &Ticket,
    fix: &Candidate,
    update: impl FnOnce(&mut Trace) -> Result<()>,
) -> Result<()> {
    assert!(ticket.proposal.is_some());
    journal::prove(db, ticket.id, &json!({"run": ticket, "candidate": fix}))?;
    journal::update(db, ticket.id, |t| {
        assert_eq!(t.run.bug, ticket.bug);
        assert_eq!(t.run.target, ticket.target);
        update(t)?;
        t.run.clone_from(ticket);
        t.seal = Some(seal(ticket, fix, t)?);
        Ok(())
    })
}

fn refusals(
    run: u64,
    step: &Step,
    parts: &[(usize, String)],
    sheet: &Sheet,
) -> Vec<(u64, usize, String)> {
    assert!(run > 0);
    let runs = std::iter::once(run).chain(step.rest().iter().map(|one| one.run));
    let told = runs.zip(0..).map(|(run, nr)| {
        let own = parts.iter().filter(|(at, _)| *at == nr);
        let own: Vec<_> = own.map(|(_, why)| &**why).collect();
        let all = sheet.meter.summary.clone();
        let all = all.filter(|_| nr == 0 && parts.is_empty());
        (run, nr, all.unwrap_or_else(|| own.join(" | ")))
    });
    let told: Vec<_> = told.filter(|(.., why)| !why.is_empty()).collect();
    assert!(told.len() <= step.rest().len() + 1);
    told
}

fn replace_evidence(trace: &mut Trace, after: u64) {
    let known = trace.stages.len() + trace.prior_attempts.len();
    assert!(trace.outcome.is_some());
    for action in [Action::Prove, Action::Verify, Action::Review] {
        let is_it = |s: &&mut Stage| s.action == action && s.is_done() && s.result != "parted";
        let own = trace.prior_attempts.iter_mut();
        let fresh = own.filter(|stage| stage.started_ms > after).rfind(is_it);
        let earlier = trace.stages.iter_mut().rfind(is_it);
        if let Some((earlier, fresh)) = earlier.zip(fresh) {
            std::mem::swap(earlier, fresh);
        }
    }
    assert_eq!(trace.stages.len() + trace.prior_attempts.len(), known);
}
