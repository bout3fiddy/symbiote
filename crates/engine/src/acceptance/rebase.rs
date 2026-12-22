use super::*;
use crate::{
    Meter, Patch, Plan, Snapshot, Trace, Workers,
    journal::{STAGES_MAX, Stage},
};
use symbiote_core::{Action, Candidate, Reply, Step, reproduced};

struct Rebase {
    plan: Plan,
    snapshot: Snapshot,
    candidate: Candidate,
    changes: Vec<Patch>,
}

impl Repo {
    pub fn pre_rebase_next(&self, workers: &mut dyn Workers) -> Result<Option<Value>> {
        let _lock = self.lock()?;
        let mut state = self.state()?;
        if state.suspended.is_some() || !state.jobs.is_empty() || state.active.is_some() {
            return Ok(None);
        }
        let Some(active) = state.delivery.clone() else {
            return Ok(None);
        };
        let Phase::Monitoring(target_head) = active.phase else {
            return Ok(None);
        };
        let Some(mut next) = state.queue.first().cloned() else {
            return Ok(None);
        };
        if next.phase != Phase::Preparing || next.base == target_head {
            return Ok(None);
        }
        let policy = next.policy.clone();
        if self.binding().ok().as_ref() != Some(&policy) || !self.clean()? {
            return Ok(None);
        }
        assert_ne!(next.id, active.id);
        if self.upstream.is_some() {
            self.refresh()?;
        }
        let head = self.base()?.head;
        if head == next.base {
            return Ok(None);
        }
        if head != target_head
            && self
                .git(&["merge-base", "--is-ancestor", &target_head, &head])
                .is_err()
        {
            return Ok(None);
        }
        let id = next.id;
        let result = self.rebase_delivery(&mut state, &mut next, &head, &policy, workers)?;
        assert_eq!(state.delivery.as_ref().map(|j| j.id), Some(active.id));
        assert_eq!(state.queue[0].id, id);
        match result {
            RebaseOutcome::Rebased => {
                assert_eq!(next.base, head);
                assert_eq!(next.verified_tree(), Some(next.tree.as_str()));
                assert_eq!(next.phase, Phase::Preparing);
                state.queue[0] = next;
                self.save(&state)?;
                Ok(Some(json!({"pre_rebased": id, "base": head})))
            }
            RebaseOutcome::Rejected => self.close_queued(&mut state, next, Outcome::Rejected),
            RebaseOutcome::Stale => self.close_queued(&mut state, next, Outcome::Stale),
        }
    }

    fn close_queued(
        &self,
        state: &mut State,
        job: Delivery,
        outcome: Outcome,
    ) -> Result<Option<Value>> {
        assert!(matches!(outcome, Outcome::Rejected | Outcome::Stale));
        assert_eq!(state.queue.first().map(|j| j.id), Some(job.id));
        let id = job.id;
        let trace = self.trace(id)?.context("missing trace")?;
        let receipt = Receipt {
            repository: job.policy.repository,
            outcome,
            merged: None,
            gate: Gate::Missing,
        };
        self.update_trace(&trace.run, |t| {
            t.delivery = Some(receipt.clone());
            Ok(())
        })?;
        state.queue.remove(0);
        assert!(state.queue.iter().all(|j| j.id != id));
        assert!(state.delivery.as_ref().is_some_and(|j| j.id != id));
        state.finish(self, trace.run, outcome)?;
        Ok(Some(
            json!({"id": id, "outcome": outcome, "delivery": receipt}),
        ))
    }

    pub(super) fn rebase_delivery(
        &self,
        state: &mut State,
        job: &mut Delivery,
        current: &str,
        policy: &Policy,
        workers: &mut dyn crate::Workers,
    ) -> Result<RebaseOutcome> {
        assert_ne!(job.base, current);
        assert!(matches!(job.phase, Phase::Preparing | Phase::Checking(_)));
        assert_eq!(&job.policy, policy);
        if self.base()?.head != current {
            if self.upstream.is_some() && self.clean()? {
                self.refresh()?;
            }
            if self.base()?.head != current {
                return Ok(RebaseOutcome::Stale);
            }
        }
        let trace = self.trace(job.id)?.context("missing trace")?;
        ensure!(job.matches_run(&trace.run), "stale queue identity");
        if !trace.clean_suite() {
            return Ok(RebaseOutcome::Stale);
        }
        let Some(mut pending) = self.prepare_rebase(&trace)? else {
            return Ok(RebaseOutcome::Stale);
        };
        let overlaps = pending.overlaps(self, &trace, current)?;
        let attempts = if overlaps { 3 } else { 2 };
        if trace.prior_attempts.len() + attempts > STAGES_MAX {
            return Ok(RebaseOutcome::Stale);
        }
        let ticket = &trace.run;
        let mut step = Step::Prove(pending.candidate.proof.claim.clone());
        let reply = pending.attempt(self, ticket, workers, &step, Meter::default())?;
        let Reply::Prove(probes) = reply.reply else {
            return Ok(RebaseOutcome::Stale);
        };
        let Some(failure) = reproduced(&probes) else {
            return Ok(RebaseOutcome::Stale);
        };
        pending.candidate.proof.failure = failure.to_owned();
        step = Step::Verify(pending.candidate.clone());
        let baseline_before = state
            .baseline_entry(&pending.plan.key())
            .filter(|entry| !entry.unparsed)
            .map(|entry| entry.failures.clone());
        let meter = Meter {
            baseline_before,
            fast_rebase: !overlaps && !policy.checks.is_empty(),
            ..Default::default()
        };
        let result = pending.check(self, ticket, state, workers, &step, meter)?;
        if !result {
            return Ok(RebaseOutcome::Stale);
        }
        if overlaps {
            let meter = review_meter(&trace);
            step = Step::Review(pending.candidate.clone());
            let reply = pending.attempt(self, ticket, workers, &step, meter)?;
            if !matches!(reply.reply, Reply::Review(true)) {
                return Ok(RebaseOutcome::Rejected);
            }
        }
        pending.publish(self, job, current, policy, trace, overlaps)
    }

    fn prepare_rebase(&self, trace: &Trace) -> Result<Option<Rebase>> {
        let runtime = trace.runtime.context("missing runtime")?;
        let info = self.inspect(trace.run.id, true)?;
        validate(trace, &info["evidence"]["candidate"])?;
        let mut candidate: symbiote_core::Candidate =
            serde_json::from_value(info["evidence"]["candidate"].clone())
                .context("missing candidate")?;
        let full_inv = self.discover(Some(runtime))?;
        if full_inv.is_harness || full_inv.guidance.proposals_only {
            return Ok(None);
        }
        let Ok(mut plan) = self.plan_for_target(full_inv, runtime, &trace.run.target, None, None)
        else {
            return Ok(None);
        };
        if candidate.proof.claim.existing.is_some() {
            plan.retain_regression = false;
        }
        if !candidate.edit.files.is_empty()
            || !candidate.edit.companions.is_empty()
            || !candidate.edit.additional.is_empty()
        {
            let Ok(old_context) = self.catalog_at(trace.run.base.clone(), runtime) else {
                return Ok(None);
            };
            if !remap_edit(&mut candidate.edit, &old_context, &trace.companions, &plan) {
                return Ok(None);
            }
        }
        assert_eq!(plan.recipe.runtime, runtime);
        assert_eq!(plan.target, trace.run.target);
        assert!(!plan.proposals_only);
        let snapshot = self.snapshot(&plan)?;
        let Some(changes) = snapshot.changes(&plan, &candidate) else {
            return Ok(None);
        };
        assert!(!changes.is_empty());
        assert!(changes.len() <= plan.max_files + usize::from(plan.retain_regression));
        Ok(Some(Rebase {
            plan,
            snapshot,
            candidate,
            changes,
        }))
    }
}

struct Observation {
    reply: Reply,
    baseline: Option<(Vec<[String; 2]>, bool)>,
    timed_out: bool,
    clean_suite: bool,
}
impl Rebase {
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
        assert!(!meter.fast_rebase || action == Action::Verify);
        assert!(meter.baseline_before.is_none() || action == Action::Verify);
        assert_eq!(ticket.target, self.plan.target);
        let started_ms = crate::now_ms()?;
        repo.update_trace(ticket, |trace| {
            ensure!(
                trace.prior_attempts.len() < STAGES_MAX,
                "rebase history full"
            );
            ensure!(
                trace
                    .prior_attempts
                    .last()
                    .is_none_or(|s| s.duration_ms.is_some()),
                "interrupted rebase needs reconciliation"
            );
            trace
                .prior_attempts
                .push(Stage::pending(action, started_ms));
            Ok(())
        })?;
        let reply = workers.execute(step, &self.plan, &self.snapshot, &mut meter);
        let baseline = meter.baseline_observed.take();
        let clean_suite = meter.clean_suite();
        let timed_out = meter.checks.iter().any(|c| c.code == 124);
        let duration_ms = crate::now_ms()?.saturating_sub(started_ms);
        repo.update_trace(ticket, |trace| {
            let label = match &reply {
                Ok(value @ (Reply::Prove(_) | Reply::Verify { .. } | Reply::Review(_))) => {
                    trace.reply(value, &mut meter)
                }
                Ok(_) => "unexpected_reply",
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
            baseline,
            timed_out,
            clean_suite,
        })
    }

    fn check(
        &self,
        repo: &Repo,
        ticket: &Ticket,
        state: &mut State,
        workers: &mut dyn Workers,
        step: &Step,
        meter: Meter,
    ) -> Result<bool> {
        assert!(matches!(step, Step::Verify(_)));
        let observed = self.attempt(repo, ticket, workers, step, meter)?;
        assert!(!observed.timed_out || !observed.clean_suite);
        if let Some((failures, unparsed)) = observed.baseline {
            state.record_baseline(self.plan.key(), failures, unparsed);
        }
        if !matches!(observed.reply, Reply::Verify { .. }) {
            return Ok(false);
        }
        if observed.reply.repair_failed() {
            ensure!(!observed.timed_out, "rebase verification timed out");
            return Ok(false);
        }
        Ok(observed.clean_suite)
    }

    fn overlaps(&self, repo: &Repo, trace: &Trace, current: &str) -> Result<bool> {
        assert_eq!(self.plan.target, trace.run.target);
        assert_ne!(trace.run.base.head, current);
        let diff = repo.git(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &trace.run.base.head,
            current,
        ])?;
        let moved: std::collections::BTreeSet<&str> = diff.split_terminator('\0').collect();
        Ok(self.changes.iter().any(|p| moved.contains(p.path.as_str()))
            || trace.companions.iter().any(|p| moved.contains(p.as_str()))
            || moved.contains(trace.run.target.as_str()))
    }

    fn publish(
        self,
        repo: &Repo,
        job: &mut Delivery,
        current: &str,
        policy: &Policy,
        trace: Trace,
        overlaps: bool,
    ) -> Result<RebaseOutcome> {
        let Self {
            plan,
            candidate,
            changes,
            ..
        } = self;
        assert_eq!(job.id, trace.run.id);
        assert_eq!(trace.run.target, plan.target);
        assert_ne!(job.base, current);
        let rebased_paths = changes.iter().map(|p| p.path.clone()).collect();
        ensure!(
            plan.base.head == current && repo.base()? == plan.base,
            "base changed during rebase"
        );
        let (new_branch, new_commit) = repo.publish(&plan.base, changes, job.id)?;
        let new_tree = repo.git(&["rev-parse", &format!("{new_commit}^{{tree}}")])?;
        repo.verify_project(policy, &new_tree)?;
        ensure!(
            repo.base()? == plan.base && repo.binding()? == *policy,
            "base or policy changed"
        );
        let mut new_ticket = trace.run.clone();
        new_ticket.base = plan.base.clone();
        new_ticket.proposal = Some(crate::Proposal {
            title: candidate.proof.claim.title.clone(),
            branch: new_branch.clone(),
            commit: new_commit.clone(),
        });
        crate::atomic(
            &repo.state_dir,
            &format!("proof-{}.json", job.id),
            &serde_json::to_vec_pretty(&json!({"run": new_ticket, "candidate": candidate}))?,
        )?;
        repo.update_trace(&new_ticket, |t| {
            t.run = new_ticket.clone();
            t.changed = rebased_paths;
            t.companions = plan.companions.iter().map(|c| c.path.clone()).collect();
            replace_evidence(t, trace.prior_attempts.len(), overlaps)?;
            t.outcome = Some(Outcome::Ready);
            t.seal = Some(seal(&new_ticket, &candidate, t)?);
            Ok(())
        })?;
        job.base = current.to_owned();
        job.commit = new_commit;
        job.verified_tree = Some(new_tree.clone());
        job.tree = new_tree;
        job.branch = new_branch;
        job.phase = Phase::Preparing;
        assert_eq!(job.verified_tree(), Some(job.tree.as_str()));
        assert_eq!(job.base, new_ticket.base.head);
        assert!(job.phase.sha().is_none());
        Ok(RebaseOutcome::Rebased)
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

fn replace_evidence(trace: &mut Trace, start: usize, overlaps: bool) -> Result<()> {
    let active = trace.stages.len();
    let count = if overlaps { 3 } else { 2 };
    ensure!(
        trace.prior_attempts.len() == start + count,
        "unexpected rebase history"
    );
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

fn remap_edit(
    edit: &mut symbiote_core::Edit,
    old_context: &[String],
    old_companions: &[String],
    plan: &crate::Plan,
) -> bool {
    let edits = edit.companions.len() + edit.files.len() + edit.additional.len();
    if !remap_catalog(edit, old_context, plan) {
        return false;
    }
    let mut slot_map = std::collections::BTreeMap::new();
    let mut promoted = std::collections::BTreeMap::new();
    let mut kept_companions = Vec::with_capacity(edit.companions.len());
    let mut promoted_companions = Vec::new();
    for change in std::mem::take(&mut edit.companions) {
        let Some(path) = change
            .slot
            .checked_sub(1)
            .and_then(|i| old_companions.get(i))
        else {
            return false;
        };
        if let Some(i) = plan.companions.iter().position(|c| &c.path == path) {
            let new_slot = i + 1;
            slot_map.insert(change.slot, new_slot);
            kept_companions.push(symbiote_core::CompanionEdit {
                slot: new_slot,
                ..change
            });
        } else if let Some(cat) = plan.context.iter().position(|p| p == path) {
            promoted.insert(change.slot, cat);
            promoted_companions.push(symbiote_core::FileEdit {
                catalog_slot: cat,
                before: change.before,
                after: change.after,
            });
        } else {
            return false;
        }
    }
    let Some(promoted_additional) = remap_additional(edit, &slot_map, &promoted) else {
        return false;
    };
    edit.companions = kept_companions;
    combine_files(edit, promoted_companions, promoted_additional);
    assert_eq!(
        edits,
        edit.companions.len() + edit.files.len() + edit.additional.len()
    );
    assert!(
        edit.files
            .iter()
            .all(|e| e.catalog_slot < plan.context.len())
    );
    true
}

fn remap_additional(
    edit: &mut symbiote_core::Edit,
    slots: &std::collections::BTreeMap<usize, usize>,
    promoted: &std::collections::BTreeMap<usize, usize>,
) -> Option<Vec<symbiote_core::FileEdit>> {
    let count = edit.additional.len();
    let mut kept = Vec::with_capacity(count);
    let mut extra = Vec::new();
    for change in std::mem::take(&mut edit.additional) {
        if change.slot == 0 {
            kept.push(change);
        } else if let Some(&slot) = slots.get(&change.slot) {
            assert_ne!(slot, 0);
            kept.push(symbiote_core::CompanionEdit { slot, ..change });
        } else {
            extra.push(symbiote_core::FileEdit {
                catalog_slot: *promoted.get(&change.slot)?,
                before: change.before,
                after: change.after,
            });
        }
    }
    assert_eq!(kept.len() + extra.len(), count);
    edit.additional = kept;
    Some(extra)
}

fn remap_catalog(edit: &mut symbiote_core::Edit, old_context: &[String], plan: &Plan) -> bool {
    for change in &mut edit.files {
        let Some(path) = old_context.get(change.catalog_slot) else {
            return false;
        };
        let Some(slot) = plan.context.iter().position(|p| p == path) else {
            return false;
        };
        change.catalog_slot = slot;
        assert_eq!(&plan.context[change.catalog_slot], path);
    }
    true
}

fn combine_files(
    edit: &mut symbiote_core::Edit,
    promoted_companions: Vec<symbiote_core::FileEdit>,
    promoted_additional: Vec<symbiote_core::FileEdit>,
) {
    if !promoted_companions.is_empty() || !promoted_additional.is_empty() {
        let mut combined = Vec::with_capacity(
            promoted_companions.len() + edit.files.len() + promoted_additional.len(),
        );
        combined.extend(promoted_companions);
        combined.extend(std::mem::take(&mut edit.files));
        combined.extend(promoted_additional);
        edit.files = combined;
    }
}
