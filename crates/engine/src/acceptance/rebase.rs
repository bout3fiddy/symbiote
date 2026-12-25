use super::{evidence::has_shown, *};
use crate::round::next::{self, Next};
use crate::{
    BudgetStop, Meter, Plan, Sheet, Snapshot, Trace, Workers,
    journal::{STAGES_MAX, Stage},
};
use symbiote_core::schedule::Unfinished;
use symbiote_core::{Action, Candidate, Reply, Step};

const RECHECKS_MAX: usize = 3;
const _: () = assert!(RECHECKS_MAX < STAGES_MAX);

struct Rebase {
    plan: Plan,
    snapshot: Snapshot,
    candidate: Candidate,
    paths: Vec<String>,
    tree: String,
    finders: Vec<String>,
}

impl Repo {
    pub(super) fn rebase_delivery(
        &self,
        state: &mut State,
        job: &mut Delivery,
        current: &str,
    ) -> Result<bool> {
        assert!(matches!(job.phase, Phase::Preparing | Phase::Checking(_)));
        assert_ne!(job.base, current);
        if self.base()?.head != current && self.upstream.is_some() && self.clean()? {
            self.refresh()?;
        }
        ensure!(
            self.base()?.head == current,
            "the default branch moved again"
        );
        let trace = self.trace(job.id)?.context("missing trace")?;
        ensure!(job.matches_run(&trace.run), "stale queue identity");
        let Some(rebase) = self.prepare_rebase(&trace)? else {
            return Ok(false);
        };
        rebase.publish(self, state, job, &trace)?;
        assert_eq!(job.base, current);
        Ok(true)
    }

    pub(super) fn recheck_delivery(
        &self,
        lock: &File,
        state: &mut State,
        job: &mut Delivery,
        workers: &mut dyn Workers,
    ) -> Result<Option<Outcome>> {
        assert!(matches!(job.phase, Phase::Checking(_)));
        let Some(earlier) = job.proven_on.clone() else {
            return Ok(None);
        };
        assert_ne!(earlier, job.base);
        let saved = self.saved_step(job.id)?;
        let now = crate::now_ms()?;
        let is_due = saved.as_ref().is_none_or(|(left, _)| left.is_due(now));
        if !is_due || self.is_paused()? || self.base()?.head != job.base {
            return Ok(None);
        }
        let trace = self.trace(job.id)?.context("missing trace")?;
        let Some(mut rebase) = self.prepare_rebase(&trace)? else {
            return Ok(Some(Outcome::Stale));
        };
        ensure!(rebase.tree == job.tree, Unfit(job.id));
        let is_touched = rebase.overlaps(self, &trace, &earlier)?;
        let after = job.rechecked_after;
        let resumed = rebase.resume(&trace, after, saved, is_touched);
        let (left, step) = resumed.context(Unfit(job.id))?;
        let is_full = trace.prior_attempts.len() + RECHECKS_MAX > STAGES_MAX;
        if is_full || left.is_given_up() {
            return Ok(Some(Outcome::Stale));
        }
        let recheck = || rebase.recheck(self, &trace, workers, (step, is_touched));
        let held = self.unlocked(lock, state, job, recheck)?;
        if held.is_none() {
            job.proven_on = None;
            state.track(job);
            self.change(|db| {
                rebase.record(db, &trace.run, |t| replace_evidence(t, after, is_touched))?;
                state.save(db)
            })?;
        }
        assert_eq!(job.proven_on.is_none(), held.is_none());
        Ok(held)
    }

    fn prepare_rebase(&self, trace: &Trace) -> Result<Option<Rebase>> {
        let runtime = trace.runtime.context("missing runtime")?;
        let info = self.inspect(trace.run.id, true)?;
        let finders = self.finders(trace)?;
        validate(trace, &info["evidence"]["candidate"], &finders).context(Unfit(trace.run.id))?;
        let candidate: symbiote_core::Candidate =
            serde_json::from_value(info["evidence"]["candidate"].clone())
                .context("missing candidate")?;
        let full_inv = self.discover(Some(runtime))?;
        if full_inv.guidance.proposals_only {
            return Ok(None);
        }
        let claim = Some(&candidate.proof.claim);
        let Ok(mut plan) = self.plan_for_run(full_inv, trace, claim, None) else {
            return Ok(None);
        };
        let is_bare = candidate.edit.test.is_none();
        plan.spare_test(is_bare, "it was approved before one was asked for");
        assert_eq!(plan.recipe.runtime, runtime);
        assert!(!plan.proposals_only);
        let snapshot = match self.snapshot(&plan) {
            Err(_) if plan.undo.is_some() => return Ok(None),
            taken => taken?,
        };
        let Some(changes) = snapshot.patched(&plan, &candidate.edit) else {
            return Ok(None);
        };
        assert!(!changes.is_empty());
        assert!(changes.len() <= plan.files_max());
        let paths = changes.iter().map(|patch| patch.path.clone()).collect();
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

impl Rebase {
    fn next(&self, step: Step) -> Next {
        assert!(!matches!(step, Step::Judge(_) | Step::Repair(_)));
        assert!(!self.plan.proposals_only);
        Next::first(&self.plan, step)
    }

    fn resume(
        &self,
        trace: &Trace,
        after: u64,
        saved: Option<(Unfinished, Value)>,
        is_touched: bool,
    ) -> Result<(Unfinished, Step)> {
        assert!(!self.plan.proposals_only);
        let (left, saved) = saved.context("missing saved step")?;
        assert_eq!(left.id, trace.run.id);
        let saved: Next = serde_json::from_value(saved)?;
        let (step, mut own) = (saved.step.clone(), self.candidate.clone());
        let done = trace.last_recheck(after);
        ensure!(
            step.follows(done, is_touched),
            "a step without its evidence"
        );
        if let Step::Verify(fix) | Step::Review(fix) | Step::Publish(fix) = &step {
            let is_proof = |s: &&Stage| s.started_ms > after && s.action == Action::Prove;
            let proof = trace.prior_attempts.iter().rfind(is_proof);
            let failure = &fix.proof.failure;
            let is_shown = proof.is_some_and(|proof| has_shown(&proof.meter, failure));
            ensure!(is_shown, "another failure");
            own.proof.failure.clone_from(failure);
            ensure!(*fix == own, "another fix");
        }
        let claim = step.claim();
        let is_ours = claim.is_none_or(|claim| *claim == own.proof.claim);
        ensure!(is_ours, "a step of other work");
        ensure!(
            json!(saved) == json!(self.next(step.clone())),
            "more than a step"
        );
        assert_ne!(step.action(), Some(Action::Hunt));
        Ok((left, step))
    }

    fn recheck(
        &mut self,
        repo: &Repo,
        trace: &Trace,
        workers: &mut dyn Workers,
        (mut step, is_touched): (Step, bool),
    ) -> Result<Option<Outcome>> {
        assert!(sha(&self.tree));
        assert!(!self.paths.is_empty());
        assert_eq!(trace.outcome, Some(Outcome::Ready));
        for _ in 0..=RECHECKS_MAX {
            step = match step {
                Step::Stop(outcome) => return Ok(Some(outcome)),
                Step::Publish(fix) => {
                    self.candidate = fix;
                    return Ok(None);
                }
                step => self.attempt(repo, trace, workers, (step, is_touched))?,
            };
        }
        bail!("a re-check exceeded its steps")
    }

    fn review_sheet(&self, trace: &Trace) -> Sheet {
        assert!(trace.run.proposal.is_some());
        let author = trace.stages.iter().rfind(|s| s.action == Action::Repair);
        let author = author.and_then(|stage| stage.meter.model.clone());
        assert!(author.as_ref().is_some_and(|model| !model.is_empty()));
        assert!(self.finders.iter().all(|model| !model.is_empty()));
        Sheet {
            exclude_models: self.finders.iter().cloned().chain(author).collect(),
            ..Default::default()
        }
    }

    fn attempt(
        &self,
        repo: &Repo,
        trace: &Trace,
        workers: &mut dyn Workers,
        (step, is_touched): (Step, bool),
    ) -> Result<Step> {
        let (run, action) = (&trace.run, step.action().context("terminal step")?);
        assert_eq!(run.target, self.plan.target);
        let mut sheet = match action {
            Action::Review => self.review_sheet(trace),
            _ => Sheet::default(),
        };
        sheet.fast = action == Action::Verify;
        assert!(sheet.meter.is_idle());
        assert!(sheet.baseline_before.is_none());
        let lock = repo.transaction(true)?;
        repo.change(|db| {
            journal::update(db, run.id, |trace| {
                sheet.origin = repo.origin(run.id, trace.begin_late(action)?);
                Ok(())
            })
        })?;
        drop(lock);
        assert!(sheet.origin.is_some());
        let reply = workers.execute(&step, &self.plan, &self.snapshot, &mut sheet);
        assert!(sheet.baseline_observed.is_none());
        let reply = reply.and_then(|reply| settled(reply, &sheet.meter));
        let failure = reply.as_ref().err().filter(|_| !sheet.meter.is_idle());
        let by = failure.map(|error| BudgetStop::cut_off(error, &sheet.meter));
        let by = by.transpose()?;
        let _lock = repo.transaction(true)?;
        repo.change(|db| {
            journal::update(db, run.id, |trace| trace.rechecked(sheet, reply.as_ref()))?;
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => {
                    if let Some(by) = by {
                        next::cut_off(db, run.id, by)?;
                    }
                    return Ok(Err(error));
                }
            };
            let step = step.recheck(reply, &self.candidate, is_touched);
            let step = step.map_err(|_| anyhow::anyhow!("reply belongs to another stage"))?;
            let next = self.next(step);
            next.save(db, run.id)?;
            Ok(Ok(next.step))
        })?
    }

    fn overlaps(&self, repo: &Repo, trace: &Trace, earlier: &str) -> Result<bool> {
        assert_eq!(self.plan.target, trace.run.target);
        assert!(sha(earlier));
        let diff = repo.git(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            earlier,
            &self.plan.base.head,
        ])?;
        let moved: std::collections::BTreeSet<&str> = diff.split_terminator('\0').collect();
        Ok(self.paths.iter().any(|path| moved.contains(path.as_str()))
            || trace.companions.iter().any(|p| moved.contains(p.as_str()))
            || moved.contains(trace.run.target.as_str()))
    }

    fn publish(
        self,
        repo: &Repo,
        state: &mut State,
        job: &mut Delivery,
        trace: &Trace,
    ) -> Result<()> {
        assert_eq!(job.id, trace.run.id);
        assert_eq!(trace.run.target, self.plan.target);
        let base = &self.plan.base;
        let made_ms = trace.started_ms;
        let (branch, commit) =
            repo.publish_tree(base, &self.tree, &self.paths[0], job.id, made_ms)?;
        ensure!(
            repo.base()? == *base && repo.binding()? == job.policy,
            "base or policy changed"
        );
        let mut ticket = trace.run.clone();
        ticket.base = base.clone();
        ticket.proposal = Some(crate::Proposal {
            title: self.candidate.proof.claim.title.clone(),
            branch: branch.clone(),
            commit: commit.clone(),
        });
        let earlier = std::mem::replace(&mut job.base, base.head.clone());
        let earlier = job.proven_on.take().or(Some(earlier));
        job.proven_on = earlier.filter(|on| *on != job.base);
        job.rechecked_after = trace.latest();
        assert!(job.rechecked_after > 0);
        (job.commit, job.branch) = (commit, branch);
        job.tree.clone_from(&self.tree);
        job.verified_tree = None;
        job.phase = Phase::Preparing;
        assert!(job.matches_run(&ticket));
        assert_ne!(job.proven_on.as_ref(), Some(&job.base));
        state.track(job);
        let companions = self.plan.companions.iter().map(|c| c.path.clone());
        repo.change(|db| {
            self.record(db, &ticket, |t| {
                t.changed.clone_from(&self.paths);
                t.companions = companions.collect();
                Ok(())
            })?;
            let claim = self.candidate.proof.claim.clone();
            self.next(Step::Prove(claim)).save(db, ticket.id)?;
            state.save(db)
        })
    }

    fn record(
        &self,
        db: &Saving<'_>,
        ticket: &Ticket,
        update: impl FnOnce(&mut Trace) -> Result<()>,
    ) -> Result<()> {
        assert_eq!(ticket.base, self.plan.base);
        assert!(ticket.proposal.is_some());
        let proof = json!({"run": ticket, "candidate": self.candidate});
        journal::prove(db, ticket.id, &proof)?;
        journal::update(db, ticket.id, |t| {
            assert_eq!(t.run.bug, ticket.bug);
            assert_eq!(t.run.target, ticket.target);
            t.run.clone_from(ticket);
            update(t)?;
            t.seal = Some(seal(ticket, &self.candidate, t)?);
            Ok(())
        })
    }
}

fn settled(reply: Reply, meter: &Meter) -> Result<Reply> {
    let Reply::Verify { checks, probes } = reply else {
        return Ok(reply);
    };
    let is_late = meter.checks.iter().any(|check| check.code == 124);
    let is_clean = meter.clean_suite();
    assert!(!is_late || !is_clean);
    ensure!(!is_late, "rebase verification timed out");
    let checks = checks && is_clean;
    Ok(Reply::Verify { checks, probes })
}

fn replace_evidence(trace: &mut Trace, after: u64, is_touched: bool) -> Result<()> {
    let known = trace.stages.len() + trace.prior_attempts.len();
    let count = if is_touched { RECHECKS_MAX } else { 2 };
    let actions = [Action::Prove, Action::Verify, Action::Review];
    assert!(count <= trace.prior_attempts.len());
    assert!(trace.outcome.is_some());
    for action in actions.into_iter().take(count) {
        let is_it = |stage: &&mut Stage| stage.action == action;
        let own = trace.prior_attempts.iter_mut();
        let fresh = own.filter(|stage| stage.started_ms > after).rfind(is_it);
        let fresh = fresh.context("missing new evidence")?;
        let earlier = trace.stages.iter_mut().rfind(is_it);
        let earlier = earlier.context("missing previous evidence")?;
        ensure!(fresh.duration_ms.is_some(), "unfinished evidence");
        std::mem::swap(earlier, fresh);
        assert_eq!(earlier.action, fresh.action);
        assert_ne!(earlier.result, "pending");
    }
    assert_eq!(trace.stages.len() + trace.prior_attempts.len(), known);
    Ok(())
}
