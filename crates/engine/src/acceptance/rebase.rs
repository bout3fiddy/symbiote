use super::{evidence::has_shown, turn::Claimed, turn::Step as Turn, turn::is_next, *};
use crate::{
    BudgetStop, Meter, Origin, Plan, Sheet, Snapshot, Trace, Workers,
    journal::Stage,
    round::{case::Case, list::split},
    talk,
};
use std::collections::BTreeSet;
use symbiote_core::{
    Action, Candidate, Reply, Step,
    accept::{Next, recheck, rest_ms},
    reproduced,
};

const LISTED: &str = "SELECT value -> '$.target' FROM run, json_each(
        coalesce(proof -> '$.candidate.proof.rest', proof -> '$.proof.rest'))
    WHERE run.id = ?1";

pub struct Recheck {
    fix: Claimed,
    ticket: Ticket,
}

struct Rebase {
    plan: Plan,
    snapshot: Snapshot,
    candidate: Candidate,
    paths: Vec<String>,
    tree: String,
    finders: Vec<String>,
}

impl Repo {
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
        let rebase = self.prepare_rebase(&trace, &[])?;
        ensure!(
            self.base()?.head == current,
            "the default branch moved again"
        );
        let Some(mut rebase) = rebase else {
            return Ok(false);
        };
        let gone = self.rules_of(&mut rebase.plan, &rebase.candidate.proof.rest)?;
        if gone.is_empty() {
            rebase.publish(self, fix, &trace, None)?;
        } else {
            let Some(left) = self.prepare_rebase(&trace, &gone)? else {
                return Ok(false);
            };
            let parts: Vec<_> = gone
                .into_iter()
                .map(|nr| (nr, "Rule changed".into()))
                .collect();
            left.publish(self, fix, &trace, Some((&rebase.candidate, &parts)))?;
        }
        assert_eq!(fix.job.base, current);
        Ok(true)
    }

    pub(super) fn part_delivery(
        &self,
        fix: &mut Claimed,
        remote: &mut impl Remote,
        trace: &Trace,
    ) -> Result<Option<Outcome>> {
        let (whole, _) = self.sealed(trace)?;
        let parts = std::mem::take(&mut fix.job.parts);
        let refused: Vec<_> = parts.iter().map(|(nr, _)| *nr).collect();
        assert!(!refused.is_empty() && fix.job.group.is_empty());
        let is_refused = refused.contains(&0);
        let left = match is_refused {
            true => None,
            false => self.prepare_rebase(trace, &refused)?,
        };
        let Some(left) = left else {
            let after = fix.job.rechecked_after;
            fix.save(self, |db| {
                record(db, &trace.run, &whole, |t| {
                    split(db, t, &whole, &parts, after)
                })
            })?;
            return Ok(Some(
                [Outcome::Stale, Outcome::Rejected][usize::from(is_refused)],
            ));
        };
        let previous = fix.job.clone();
        fix.job.unpublish();
        fix.job.refused = None;
        left.publish(self, fix, trace, Some((&whole, &parts)))?;
        let _ = previous.clear_branch(remote);
        assert!(fix.job.proven_on.is_some());
        Ok(None)
    }

    pub fn is_recheck_due(&self, now_ms: u64) -> bool {
        assert!(now_ms > 0);
        self.next_recheck(now_ms, true, &|_| false)
            .is_ok_and(|next| next.is_some())
    }

    pub fn take_recheck(
        &self,
        now_ms: u64,
        can_ask: bool,
        is_out: &impl Fn(&u64) -> bool,
    ) -> Option<Recheck> {
        let taken = self.next_recheck(now_ms, can_ask, is_out).and_then(|next| {
            let Some((ticket, until_ms)) = next else {
                return Ok(None);
            };
            let fix = self.claim(&ticket, now_ms, until_ms)?;
            assert_eq!(fix.id, ticket.id);
            Ok(Some(Recheck { fix, ticket }))
        });
        taken.unwrap_or_else(|error| {
            eprintln!("Left a moved fix for later: {error:#}");
            None
        })
    }

    fn next_recheck(
        &self,
        now_ms: u64,
        can_ask: bool,
        is_out: &impl Fn(&u64) -> bool,
    ) -> Result<Option<(Ticket, u64)>> {
        let (open, real_ms) = (self.deliveries()?, crate::now_ms()?);
        let is_unproven = |job: &Approval| {
            let is_pushed = matches!(job.phase, Phase::Checking(_));
            is_pushed
                && job.proven_on.is_some()
                && job.blocked_ms.is_none()
                && job.left.is_due(real_ms)
        };
        let is_due = |row: &&Row| {
            row.state == Progress::Waiting
                && !row.run.as_ref().is_some_and(is_out)
                && row.approval().is_ok_and(is_unproven)
                && is_next(&open, row.id, now_ms)
        };
        if self.is_paused()? {
            return Ok(None);
        }
        let mut ready: Vec<_> = open.iter().filter(is_due).collect();
        if ready.len() > 1 {
            let order = Self::delivery_order(&self.store().open()?, now_ms)?;
            ready.sort_by_key(|row| (order(row.id), row.id));
        }
        for row in ready {
            let Ok(Some(ticket)) = self.recheck_of(row, can_ask) else {
                continue;
            };
            assert_eq!(row.run, Some(ticket.id));
            return Ok(Some((ticket, now_ms.max(row.after_ms))));
        }
        Ok(None)
    }

    fn recheck_of(&self, row: &Row, can_ask: bool) -> Result<Option<Ticket>> {
        let (id, job) = (row.run.context("missing run")?, row.approval()?);
        assert!(!job.is_merged());
        assert!(job.proven_on.is_some());
        if self.base()?.head != job.base || job.policy != Some(self.binding()?) {
            return Ok(None);
        }
        let trace = self.trace(id)?.context("missing trace")?;
        let step = self.recheck_step(&trace, job)?;
        assert_eq!(trace.run.id, id);
        let is_open = match step.and_then(|step| step.action()) {
            Some(action @ (Action::Prove | Action::Verify)) => {
                Self::seats(&self.store().moment()?)?.has(action)
            }
            Some(Action::Review) => return Ok(can_ask.then_some(trace.run)),
            _ => return Ok(None),
        };
        if is_open {
            return Ok(Some(trace.run));
        }
        let Some(bug) = trace.run.bug else {
            return Ok(None);
        };
        let row = self.row(bug)?;
        let bug = row.bug()?;
        let urgent =
            bug.update.is_some() || bug.severity() == Some(symbiote_core::Severity::Critical);
        Ok(urgent.then_some(trace.run))
    }

    pub(super) fn recheck_step(&self, trace: &Trace, job: &Approval) -> Result<Option<Step>> {
        assert!(job.matches_run(&trace.run));
        assert!(!job.is_merged());
        if !job.parts.is_empty() {
            return Ok(Some(Step::Stop(Outcome::Rejected)));
        }
        let earlier = job.proven_on.as_deref().context("nothing to prove again")?;
        assert!(job.split || earlier != job.base);
        let (mut fix, _) = self.sealed(trace)?;
        let after = job.rechecked_after;
        let proof = |s: &&Stage| s.started_ms > after && s.action == Action::Prove && s.is_done();
        let proof = trace.prior_attempts.iter().rfind(proof);
        let proof = proof.filter(|stage| stage.result == "reproduced");
        match (&job.failure, proof) {
            (None, None) => {}
            (Some(failure), Some(proof)) if has_shown(&proof.meter, failure) => {
                fix.proof.failure.clone_from(failure);
            }
            _ => return Err(Unfit(trace.run.id).into()),
        }
        let last = trace.last_recheck(after);
        let fresh = |s: &&Stage| s.started_ms > after && s.action != Action::Hunt && s.is_done();
        let mut attempts = trace.prior_attempts.iter().rev().filter(fresh);
        let latest = attempts.next();
        let failed_guard = latest.is_some_and(|s| {
            s.action == Action::Verify && s.meter.guards.values().any(|label| label == "failed")
        });
        let previous = attempts.next();
        let repeated = previous.is_some_and(|s| Some(s.action) == last.map(|l| l.0));
        assert!(!trace.changed.is_empty());
        let touched = job.split || !self.moved(trace, earlier)?.is_empty();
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
            _ => recheck(fix, last, touched, failed_guard, repeated),
        };
        let Some(step) = step else {
            return Ok(None);
        };
        let is_ended = matches!(step, Step::Stop(_) | Step::Publish(_));
        if !is_ended && (trace.is_full() || job.left.is_given_up()) {
            return Ok(Some(Step::Stop(Outcome::Stale)));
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
        fix.save(self, |db| {
            record(db, &trace.run, proven, |t| {
                replace_evidence(t, after);
                Ok(())
            })
        })
    }

    pub(super) fn keeps_proof(&self, mut trace: Trace, job: &Approval, base: &str) -> Result<bool> {
        assert!(sha(base));
        assert_ne!(job.base, base);
        let earlier = job.proven_on.as_deref().unwrap_or(&job.base);
        let is_tested = self.is_tested(&trace)?;
        trace.run.base.head = base.into();
        Ok(is_tested && self.moved(&trace, earlier)?.is_empty())
    }

    pub(super) fn is_tested(&self, trace: &Trace) -> Result<bool> {
        assert!(!trace.changed.is_empty());
        assert!(trace.run.proposal.is_some());
        Ok(self.sealed(trace)?.0.edit.is_tested())
    }

    pub(crate) fn moved(&self, trace: &Trace, earlier: &str) -> Result<BTreeSet<String>> {
        let base = &trace.run.base.head;
        assert!(sha(earlier));
        let diff = self.git(&["diff", "--name-only", "--no-renames", "-z", earlier, base])?;
        let listed = self.read::<String>(LISTED, [trace.run.id])?;
        let own = trace.changed.iter().chain(&trace.companions).chain(&listed);
        let own: BTreeSet<_> = own.chain([&trace.run.target]).collect();
        let moved = diff.split_terminator('\0').map(str::to_owned);
        let moved: BTreeSet<_> = moved.filter(|path| own.contains(path)).collect();
        assert!(moved.len() <= own.len());
        assert!(moved.iter().all(|path| !path.is_empty()));
        Ok(moved)
    }

    fn landed_diff(&self, trace: &Trace, job: &Approval) -> Option<String> {
        let earlier = job.proven_on.as_deref()?;
        assert!(job.matches_run(&trace.run));
        assert!(sha(earlier));
        let paths = self.moved(trace, earlier).ok()?;
        if paths.is_empty() {
            return None;
        }
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-renames",
            "--no-textconv",
            "--no-ext-diff",
            "--no-color",
            "--text",
            earlier,
            &job.base,
            "--",
        ];
        args.extend(paths.iter().map(String::as_str));
        let bytes = self
            .bytes(&args, vec![], crate::project::CHANGE_DIFF_BYTES_MAX)
            .ok()?;
        String::from_utf8(bytes)
            .ok()
            .filter(|diff| !diff.is_empty())
    }

    fn sealed(&self, trace: &Trace) -> Result<(Candidate, Vec<String>)> {
        let info = self.inspect(trace.run.id, true)?;
        let (known, mut finders) = (&info["evidence"]["candidate"], self.finders(trace)?);
        validate(trace, known, &finders).context(Unfit(trace.run.id))?;
        let fix: Candidate = serde_json::from_value(known.clone()).context("missing candidate")?;
        for one in &fix.proof.rest {
            finders.extend(self.finders(&self.trace(one.run)?.context("missing trace")?)?);
        }
        assert_eq!(trace.outcome, Some(Outcome::Ready));
        assert!(finders.iter().all(|model| !model.is_empty()));
        Ok((fix, finders))
    }

    fn prepare_rebase(&self, trace: &Trace, refused: &[usize]) -> Result<Option<Rebase>> {
        let runtime = trace.runtime.context("missing runtime")?;
        let (mut candidate, finders) = self.sealed(trace)?;
        if !refused.is_empty() {
            let Some(left) = candidate.part(refused) else {
                return Ok(None);
            };
            candidate = left;
        }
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
        assert_eq!(plan.recipe.runtime, runtime);
        assert!(!plan.proposals_only);
        let snapshot = match self.snapshot(&plan) {
            Err(_) if plan.undo.is_some() => return Ok(None),
            taken => taken?,
        };
        if let Some(change) = &candidate.proof.update {
            let (manifest, lockfile) = (&change.update.manifest, &change.update.lockfile);
            let (from, to) = (&trace.run.base.head, &plan.base.head);
            let diff = ["diff", "--name-only", from, to, "--", manifest, lockfile];
            if !self
                .git(&[&["--literal-pathspecs"], &diff[..]].concat())?
                .is_empty()
            {
                return Ok(None);
            }
        }
        let installed = candidate.proof.update.as_deref().map_or(Ok(()), |change| {
            let done = snapshot.install(&mut plan, (change, &candidate.edit));
            done.map_err(|why| format!("{why:#}"))
        });
        let tested = installed.and_then(|()| snapshot.kept_tests(&plan, &candidate.edit));
        let changes = tested.and_then(|_| snapshot.try_patched(&plan, &candidate.edit));
        let changes = match changes {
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
        let done = fix.prove_again(repo, workers);
        if let Err(error) = &done {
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
    fn prove_again(&mut self, repo: &Repo, workers: &mut impl Workers) -> Result<()> {
        assert_eq!(self.row.state, Progress::Taken);
        let trace = repo.trace(self.id)?.context("missing trace")?;
        ensure!(self.job.matches_run(&trace.run), "stale queue identity");
        let step = repo.recheck_step(&trace, &self.job)?;
        let step = step.context("main has to move first")?;
        assert_eq!(trace.run.id, self.id);
        let rebase = repo.prepare_rebase(&trace, &[])?;
        ensure!(repo.base()?.head == self.job.base, "main moved again");
        let same = rebase.filter(|rebase| rebase.tree == self.job.tree);
        let mut same = same.context(Unfit(self.id))?;
        if matches!(step, Step::Review(_)) {
            let gone = repo.rules_of(&mut same.plan, step.rest())?;
            if !gone.is_empty() {
                self.job.parts = gone
                    .into_iter()
                    .map(|nr| (nr, "Rule changed".into()))
                    .collect();
                return self.save(repo, |_| Ok(()));
            }
            same.plan
                .standings
                .pressed(step.severity().need(workers.need()));
        }
        same.attempt(repo, self, (&trace, step), workers)
    }
}

impl Rebase {
    fn review_sheet(
        &self,
        repo: &Repo,
        trace: &Trace,
        step: &Step,
        job: &Approval,
    ) -> Result<Sheet> {
        assert!(trace.run.proposal.is_some());
        let writers = repo.writers(trace)?;
        assert!(!writers.is_empty());
        let case = Case::saved(&repo.store().open()?, trace.run.id)?;
        let landed = match (job.split, &self.candidate.proof.update, &self.plan.undo) {
            (false, None, None) => repo.landed_diff(trace, job),
            _ => None,
        };
        Ok(Sheet {
            landed,
            tests: case.unwrap_or_default().tests(),
            exclude_models: [&self.finders[..], &writers].concat(),
            asks_twice: step.asks_twice(trace.run.bug),
            ..Default::default()
        })
    }

    fn attempt(
        &self,
        repo: &Repo,
        moved: &mut Claimed,
        (trace, step): (&Trace, Step),
        workers: &mut impl Workers,
    ) -> Result<()> {
        let (run, action) = (&trace.run, step.action());
        let action = action.filter(|action| *action != Action::Publish);
        let action = action.context("nothing left to check")?;
        assert!(!matches!(action, Action::Judge | Action::Repair));
        assert_eq!(run.target, self.plan.target);
        assert_eq!(moved.id, run.id);
        assert!(moved.job.proven_on.is_some());
        assert_eq!(moved.job.left.id, run.id);
        let mut sheet = match action {
            Action::Review => self.review_sheet(repo, trace, &step, &moved.job)?,
            _ => Sheet::default(),
        };
        if action == Action::Verify {
            sheet.fast = !moved.job.split;
            sheet.proves_again = !step.rest().is_empty();
            sheet.known = repo.known_on(&self.plan)?;
        }
        assert!(sheet.meter.is_idle());
        repo.change(|db| {
            ensure!(!repo.is_paused()?, "paused");
            line::write(db, &moved.row, None)?;
            journal::update(db, run.id, |trace| {
                let attempt = (run.id, trace.begin_late(action)?);
                let step = (&step, trace.stages.len(), &self.plan);
                sheet.origin = Some(Origin::new(repo, attempt, step));
                Ok(())
            })
        })?;
        assert!(sheet.origin.is_some());
        let reply = workers.execute(&step, &self.plan, &self.snapshot, &mut sheet);
        assert!(!sheet.fast || sheet.baseline_observed.is_none() || self.plan.installed.is_some());
        let refused = std::mem::take(&mut sheet.refused).into_iter();
        let refused = refused.filter(|_| action == Action::Review);
        moved.job.parts = refused.map(|(nr, _, why)| (nr, why)).collect();
        let reply = reply.and_then(|reply| settled(reply, &sheet.meter));
        let failure = reply.as_ref().err();
        let lost = failure.map(BudgetStop::cut_off);
        let job = &mut moved.job;
        job.left = job.left.tried(lost.transpose()?, sheet.meter.is_idle());
        if sheet.shared.is_some() && reply.is_ok() {
            job.blocked_ms = Some(crate::now_ms()?);
        }
        if let Ok(Reply::Prove(probes)) = &reply {
            job.failure = reproduced(probes).map(str::to_owned);
        }
        let told = match &reply {
            Ok(Reply::Review(false)) => refusals(run.id, &step, &moved.job.parts, &sheet),
            _ => vec![],
        };
        moved.save(repo, |db| {
            crate::state::measured(db, &self.plan, &mut sheet)?;
            Case::keep(db, &step, &told, &mut sheet.shown)?;
            let over = std::mem::take(&mut sheet.over);
            journal::update(db, run.id, |trace| trace.rechecked(sheet, reply.as_ref()))?;
            if reply.is_ok() {
                talk::forget(db, run.id, "*")?;
            }
            talk::over(db, run.id, &over)
        })?;
        let is_own = step.advance(reply?).is_ok();
        ensure!(is_own, "reply belongs to another stage");
        Ok(())
    }

    fn publish(
        self,
        repo: &Repo,
        fix: &mut Claimed,
        trace: &Trace,
        cut: Option<(&Candidate, &[(usize, String)])>,
    ) -> Result<()> {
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
        let after = if job.base == base.head {
            job.rechecked_after
        } else {
            trace.latest()
        };
        let earlier = std::mem::replace(&mut job.base, base.head.clone());
        let earlier = job.proven_on.take().or(Some(earlier));
        job.split |= cut.is_some();
        job.proven_on = earlier.filter(|on| job.split || *on != job.base);
        job.refused.take_if(|head| *head == job.base);
        job.rechecked_after = trace.latest();
        job.failure = None;
        job.left = job.left.tried(None, false);
        assert!(job.rechecked_after > 0);
        (job.commit, job.branch) = (commit, branch);
        job.tree.clone_from(&self.tree);
        job.verified_tree = None;
        job.phase = Phase::Preparing;
        assert!(job.matches_run(&ticket));
        assert!(job.split || job.proven_on.as_ref() != Some(&job.base));
        let companions = self.plan.companions.iter().map(|c| c.path.clone());
        fix.save(repo, |db| {
            record(db, &ticket, &self.candidate, |t| {
                if let Some((whole, parts)) = cut {
                    split(db, t, whole, parts, after)?;
                }
                t.changed.clone_from(&self.paths);
                t.companions = companions.collect();
                Ok(())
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

fn settled(reply: Reply, meter: &Meter) -> Result<Reply> {
    let (checks, probes) = match reply {
        Reply::Verify { checks, probes } => (checks, probes),
        Reply::Parted { .. } => return Ok(Reply::Review(false)),
        reply => return Ok(reply),
    };
    let is_late = meter.checks.iter().any(|check| check.code == 124);
    let is_clean = meter.clean_suite();
    assert!(!is_late || !is_clean);
    ensure!(!is_late, "rebase verification timed out");
    let checks = checks && is_clean;
    Ok(Reply::Verify { checks, probes })
}

fn replace_evidence(trace: &mut Trace, after: u64) {
    let known = trace.stages.len() + trace.prior_attempts.len();
    assert!(trace.outcome.is_some());
    for action in [Action::Prove, Action::Verify, Action::Review] {
        let is_it = |stage: &&mut Stage| stage.action == action && stage.is_done();
        let own = trace.prior_attempts.iter_mut();
        let fresh = own.filter(|stage| stage.started_ms > after).rfind(is_it);
        let earlier = trace.stages.iter_mut().rfind(is_it);
        if let Some((earlier, fresh)) = earlier.zip(fresh) {
            std::mem::swap(earlier, fresh);
        }
    }
    assert_eq!(trace.stages.len() + trace.prior_attempts.len(), known);
}
