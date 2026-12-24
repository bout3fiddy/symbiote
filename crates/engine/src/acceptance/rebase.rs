use super::*;
use crate::{BudgetStop, Meter, Plan, Snapshot, Trace, Workers, journal::STAGES_MAX};
use symbiote_core::{Action, Candidate, Reply, Step, reproduced};

struct Rebase {
    plan: Plan,
    snapshot: Snapshot,
    candidate: Candidate,
    paths: Vec<String>,
    tree: String,
}

impl Repo {
    pub(super) fn rebase_delivery(&self, job: &mut Delivery, current: &str) -> Result<bool> {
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
        rebase.publish(self, job, &trace)?;
        assert_eq!(job.base, current);
        Ok(true)
    }

    pub(super) fn recheck_delivery(
        &self,
        lock: &File,
        state: &mut State,
        job: &mut Delivery,
        workers: &mut dyn Workers,
    ) -> Result<Option<(u64, Outcome)>> {
        assert!(matches!(job.phase, Phase::Checking(_)));
        let index = job
            .riders
            .iter()
            .position(|rider| rider.proven_on.is_some());
        let member = index.map_or(&*job, |index| &job.riders[index]);
        assert!(member.id == job.id || member.base == job.base);
        assert_eq!(
            index.is_none() && member.proven_on.is_none(),
            job.is_proven()
        );
        let (id, tree) = (member.id, member.tree.clone());
        let Some(earlier) = member.proven_on.clone() else {
            return Ok(None);
        };
        if self.base()?.head != job.base {
            return Ok(None);
        }
        let stale = Ok(Some((id, Outcome::Stale)));
        let trace = self.trace(id)?.context("missing trace")?;
        trace.rebase_resolved()?;
        let Some(mut rebase) = self.prepare_rebase(&trace)? else {
            return stale;
        };
        assert_ne!(earlier, job.base);
        ensure!(rebase.tree == tree, Unfit(id));
        let overlaps = rebase.overlaps(self, &trace, &earlier)?;
        let attempts = if overlaps { 3 } else { 2 };
        if trace.prior_attempts.len() + attempts > STAGES_MAX {
            return stale;
        }
        let recheck = || match rebase.recheck(self, &trace, workers, overlaps) {
            Err(error) if BudgetStop::is_unknown(&error) => Ok(Some(Outcome::Stale)),
            settled => settled,
        };
        let held = self.unlocked(lock, state, job, recheck)?;
        if held.is_none() {
            rebase.record(self, &trace.run, |t| replace_evidence(t, overlaps))?;
            let member = match index {
                Some(index) => &mut job.riders[index],
                None => &mut *job,
            };
            assert_eq!(member.id, id);
            member.proven_on = None;
            self.save_job(state, job)?;
        }
        Ok(held.map(|outcome| (id, outcome)))
    }

    fn prepare_rebase(&self, trace: &Trace) -> Result<Option<Rebase>> {
        let runtime = trace.runtime.context("missing runtime")?;
        let info = self.inspect(trace.run.id, true)?;
        validate(trace, &info["evidence"]["candidate"]).context(Unfit(trace.run.id))?;
        let candidate: symbiote_core::Candidate =
            serde_json::from_value(info["evidence"]["candidate"].clone())
                .context("missing candidate")?;
        let full_inv = self.discover(Some(runtime))?;
        if full_inv.guidance.proposals_only {
            return Ok(None);
        }
        let Ok(mut plan) = self.plan_for_target(full_inv, runtime, &trace.run.target, None, None)
        else {
            return Ok(None);
        };
        if candidate.proof.claim.existing.is_some() {
            plan.retain_regression = false;
        }
        assert_eq!(plan.recipe.runtime, runtime);
        assert_eq!(plan.target, trace.run.target);
        assert!(!plan.proposals_only);
        plan.take_back(trace.run.undo.clone());
        let snapshot = match self.snapshot(&plan) {
            Err(_) if plan.undo.is_some() => return Ok(None),
            taken => taken?,
        };
        let Some(changes) = snapshot.changes(&plan, &candidate) else {
            return Ok(None);
        };
        assert!(!changes.is_empty());
        assert!(changes.len() <= plan.max_files + usize::from(plan.retain_regression));
        let paths = changes.iter().map(|patch| patch.path.clone()).collect();
        let tree = self.stage_tree(&plan.base.head, &changes)?;
        Ok(Some(Rebase {
            plan,
            snapshot,
            candidate,
            paths,
            tree,
        }))
    }
}

struct Observation {
    reply: Reply,
    timed_out: bool,
    clean_suite: bool,
}
impl Rebase {
    fn recheck(
        &mut self,
        repo: &Repo,
        trace: &Trace,
        workers: &mut dyn Workers,
        overlaps: bool,
    ) -> Result<Option<Outcome>> {
        assert!(sha(&self.tree));
        assert!(!self.paths.is_empty());
        let ticket = &trace.run;
        let mut step = Step::Prove(self.candidate.proof.claim.clone());
        let reply = self.attempt(repo, ticket, workers, &step, Meter::default())?;
        let Reply::Prove(probes) = reply.reply else {
            return Ok(Some(Outcome::Stale));
        };
        let Some(failure) = reproduced(&probes) else {
            return Ok(Some(Outcome::Stale));
        };
        self.candidate.proof.failure = failure.to_owned();
        step = Step::Verify(self.candidate.clone());
        let held = self.check(repo, ticket, workers, &step)?;
        if held.is_some() || !overlaps {
            return Ok(held);
        }
        step = Step::Review(self.candidate.clone());
        let reply = self.attempt(repo, ticket, workers, &step, review_meter(trace))?;
        Ok((!matches!(reply.reply, Reply::Review(true))).then_some(Outcome::Rejected))
    }

    fn attempt(
        &self,
        repo: &Repo,
        ticket: &Ticket,
        workers: &mut dyn Workers,
        step: &Step,
        mut meter: Meter,
    ) -> Result<Observation> {
        let action = step.action().context("missing rebase stage")?;
        assert!(matches!(
            action,
            Action::Prove | Action::Verify | Action::Review
        ));
        assert!(!meter.fast || action == Action::Verify);
        assert!(meter.baseline_before.is_none());
        assert_eq!(ticket.target, self.plan.target);
        let started_ms = crate::now_ms()?;
        let lock = repo.transaction(true)?;
        repo.update_trace(ticket, |trace| trace.begin_rebase_stage(action, started_ms))?;
        drop(lock);
        let reply = workers.execute(step, &self.plan, &self.snapshot, &mut meter);
        assert!(meter.baseline_observed.is_none());
        let clean_suite = meter.clean_suite();
        let timed_out = meter.checks.iter().any(|c| c.code == 124);
        let duration_ms = crate::now_ms()?.saturating_sub(started_ms);
        let _lock = repo.transaction(true)?;
        repo.update_trace(ticket, |trace| {
            let label = match &reply {
                Ok(
                    value @ (Reply::Prove(_)
                    | Reply::Verify { .. }
                    | Reply::Review(_)
                    | Reply::Judge(false)
                    | Reply::InvalidProbe),
                ) => trace.reply(value, &mut meter),
                Ok(_) => "unexpected_reply",
                Err(error) if BudgetStop::is_unknown(error) => "unknown",
                Err(_) => "error",
            };
            let last = trace
                .prior_attempts
                .last_mut()
                .context("missing rebase attempt")?;
            ensure!(
                last.action == action
                    && last.started_ms == started_ms
                    && last.duration_ms.is_none(),
                "rebase attempt changed"
            );
            last.finish(label, duration_ms);
            last.meter = meter;
            assert!(last.duration_ms.is_some());
            assert_ne!(last.result, "pending");
            Ok(())
        })?;
        Ok(Observation {
            reply: reply?,
            timed_out,
            clean_suite,
        })
    }

    fn check(
        &self,
        repo: &Repo,
        ticket: &Ticket,
        workers: &mut dyn Workers,
        step: &Step,
    ) -> Result<Option<Outcome>> {
        assert!(matches!(step, Step::Verify(_)));
        let meter = Meter {
            fast: true,
            ..Default::default()
        };
        let observed = self.attempt(repo, ticket, workers, step, meter)?;
        assert!(!observed.timed_out || !observed.clean_suite);
        ensure!(!observed.timed_out, "rebase verification timed out");
        let passed = matches!(observed.reply, Reply::Verify { .. })
            && !observed.reply.repair_failed()
            && observed.clean_suite;
        Ok((!passed).then_some(Outcome::Stale))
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

    fn publish(self, repo: &Repo, job: &mut Delivery, trace: &Trace) -> Result<()> {
        assert_eq!(job.id, trace.run.id);
        assert_eq!(trace.run.target, self.plan.target);
        let base = &self.plan.base;
        let (branch, commit) = repo.publish_tree(base, &self.tree, &self.paths[0], job.id)?;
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
        self.record(repo, &ticket, |t| {
            t.run = ticket.clone();
            t.changed.clone_from(&self.paths);
            t.companions = self
                .plan
                .companions
                .iter()
                .map(|c| c.path.clone())
                .collect();
            Ok(())
        })?;
        let earlier = std::mem::replace(&mut job.base, base.head.clone());
        let earlier = job.proven_on.take().or(Some(earlier));
        job.proven_on = earlier.filter(|on| *on != job.base);
        (job.commit, job.branch, job.tree) = (commit, branch, self.tree);
        job.verified_tree = None;
        job.phase = Phase::Preparing;
        assert!(job.matches_run(&ticket));
        assert_ne!(job.proven_on.as_ref(), Some(&job.base));
        Ok(())
    }

    fn record(
        &self,
        repo: &Repo,
        ticket: &Ticket,
        update: impl FnOnce(&mut Trace) -> Result<()>,
    ) -> Result<()> {
        assert_eq!(ticket.base, self.plan.base);
        assert!(ticket.proposal.is_some());
        let proof = json!({"run": ticket, "candidate": self.candidate});
        let name = format!("proof-{}.json", ticket.id);
        crate::atomic(&repo.state_dir, &name, &serde_json::to_vec_pretty(&proof)?)?;
        repo.update_trace(ticket, |t| {
            update(t)?;
            t.seal = Some(seal(ticket, &self.candidate, t)?);
            Ok(())
        })
    }
}

fn review_meter(trace: &Trace) -> Meter {
    let finder = trace
        .stages
        .iter()
        .rev()
        .find(|s| s.action == symbiote_core::Action::Hunt)
        .and_then(|s| s.meter.model.clone());
    let author = trace
        .stages
        .iter()
        .rev()
        .find(|s| s.action == symbiote_core::Action::Repair)
        .and_then(|s| s.meter.model.clone());
    Meter {
        exclude_models: finder.into_iter().chain(author).collect(),
        ..Default::default()
    }
}

fn replace_evidence(trace: &mut Trace, overlaps: bool) -> Result<()> {
    let active = trace.stages.len();
    let count = if overlaps { 3 } else { 2 };
    let start = trace.prior_attempts.len().checked_sub(count);
    let start = start.context("unexpected rebase history")?;
    for (offset, action) in [Action::Prove, Action::Verify, Action::Review]
        .into_iter()
        .take(count)
        .enumerate()
    {
        assert!(action != Action::Review || overlaps);
        let fresh = &mut trace.prior_attempts[start + offset];
        ensure!(
            fresh.action == action && fresh.duration_ms.is_some(),
            "wrong rebase evidence"
        );
        let previous = trace
            .stages
            .iter_mut()
            .rev()
            .find(|s| s.action == action)
            .context("missing previous evidence")?;
        std::mem::swap(previous, fresh);
        assert_eq!(previous.action, action);
        assert!(previous.duration_ms.is_some());
        assert_eq!(fresh.action, action);
    }
    assert_eq!(trace.stages.len(), active);
    assert_eq!(trace.prior_attempts.len() - start, count);
    Ok(())
}
