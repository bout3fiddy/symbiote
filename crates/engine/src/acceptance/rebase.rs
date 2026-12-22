use super::*;
use crate::{BudgetStop, Meter, Plan, Snapshot, Trace, Workers, journal::STAGES_MAX};
use symbiote_core::{Action, Candidate, Reply, Step, reproduced};

struct Rebase {
    plan: Plan,
    snapshot: Snapshot,
    candidate: Candidate,
    paths: Vec<String>,
    tree: String,
    baseline: Option<(Vec<[String; 2]>, bool)>,
}

impl Repo {
    pub fn pre_rebase_next(&self, workers: &mut dyn Workers) -> Result<Option<Value>> {
        let lock = self.transaction(true)?;
        let mut state = self.state()?;
        if state.suspended.is_some() || state.active.is_some() {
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
        let result = self.rebase_delivery(&lock, &mut state, &mut next, &head, &policy, workers)?;
        ensure!(
            state.queue.first().is_some_and(|j| j.id == id),
            "waiting delivery moved"
        );
        assert!(state.delivery.as_ref().is_none_or(|j| j.id != id));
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
            RebaseOutcome::Parked => {
                state.queue.remove(0);
                self.save(&state)?;
                Ok(Some(json!({"id": id, "parked": true})))
            }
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
        self.reopen(state, &trace.run, outcome)?;
        state.finish(self, trace.run, outcome)?;
        Ok(Some(
            json!({"id": id, "outcome": outcome, "delivery": receipt}),
        ))
    }

    pub(super) fn rebase_delivery(
        &self,
        lock: &File,
        state: &mut State,
        job: &mut Delivery,
        current: &str,
        policy: &Policy,
        workers: &mut dyn crate::Workers,
    ) -> Result<RebaseOutcome> {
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
        trace.rebase_resolved()?;
        let clean_suite = trace.clean_suite();
        assert!(!clean_suite || job.base != current);
        let Some(mut pending) = self.prepare_rebase(&trace)? else {
            return Ok(RebaseOutcome::Stale);
        };
        let overlaps = pending.overlaps(self, &trace, current)?;
        let attempts = if overlaps { 3 } else { 2 };
        if trace.prior_attempts.len() + attempts > STAGES_MAX {
            return Ok(RebaseOutcome::Stale);
        }
        let baseline_before = state
            .baseline_entry(&pending.plan.key())
            .filter(|entry| !entry.unparsed)
            .map(|entry| entry.failures.clone());
        let meter = Meter {
            baseline_before,
            fast_rebase: clean_suite && !overlaps && !policy.checks.is_empty(),
            ..Default::default()
        };
        let held = self.unlocked(lock, state, job, || {
            self.verify_project(policy, &pending.tree)?;
            pending.recheck(self, &trace, workers, meter, overlaps)
        })?;
        if let Some((failures, unparsed)) = pending.baseline.take() {
            state.record_baseline(pending.plan.key(), failures, unparsed);
        }
        if let Some(held) = held {
            return Ok(held);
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
        let paths = changes.iter().map(|patch| patch.path.clone()).collect();
        let tree = self.stage_tree(&plan.base, changes)?;
        Ok(Some(Rebase {
            plan,
            snapshot,
            candidate,
            paths,
            tree,
            baseline: None,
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
    fn recheck(
        &mut self,
        repo: &Repo,
        trace: &Trace,
        workers: &mut dyn Workers,
        meter: Meter,
        overlaps: bool,
    ) -> Result<Option<RebaseOutcome>> {
        assert!(sha(&self.tree));
        assert!(!self.paths.is_empty());
        let ticket = &trace.run;
        let mut step = Step::Prove(self.candidate.proof.claim.clone());
        let reply = self.attempt(repo, ticket, workers, &step, Meter::default())?;
        let Reply::Prove(probes) = reply.reply else {
            return Ok(Some(RebaseOutcome::Stale));
        };
        let Some(failure) = reproduced(&probes) else {
            return Ok(Some(RebaseOutcome::Stale));
        };
        self.candidate.proof.failure = failure.to_owned();
        step = Step::Verify(self.candidate.clone());
        let held = self.check(repo, ticket, workers, &step, meter)?;
        if held.is_some() || !overlaps {
            return Ok(held);
        }
        step = Step::Review(self.candidate.clone());
        let reply = self.attempt(repo, ticket, workers, &step, review_meter(trace))?;
        Ok((!matches!(reply.reply, Reply::Review(true))).then_some(RebaseOutcome::Rejected))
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
        assert!(!meter.fast_rebase || action == Action::Verify);
        assert!(meter.baseline_before.is_none() || action == Action::Verify);
        assert_eq!(ticket.target, self.plan.target);
        let started_ms = crate::now_ms()?;
        let lock = repo.transaction(true)?;
        repo.update_trace(ticket, |trace| trace.begin_rebase_stage(action, started_ms))?;
        drop(lock);
        let reply = workers.execute(step, &self.plan, &self.snapshot, &mut meter);
        let baseline = meter.baseline_observed.take();
        let clean_suite = meter.clean_suite();
        let timed_out = meter.checks.iter().any(|c| c.code == 124);
        let duration_ms = crate::now_ms()?.saturating_sub(started_ms);
        let _lock = repo.transaction(true)?;
        repo.update_trace(ticket, |trace| {
            let label = match &reply {
                Ok(value @ (Reply::Prove(_) | Reply::Verify { .. } | Reply::Review(_))) => {
                    trace.reply(value, &mut meter)
                }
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
            baseline,
            timed_out,
            clean_suite,
        })
    }

    fn check(
        &mut self,
        repo: &Repo,
        ticket: &Ticket,
        workers: &mut dyn Workers,
        step: &Step,
        meter: Meter,
    ) -> Result<Option<RebaseOutcome>> {
        assert!(matches!(step, Step::Verify(_)));
        let observed = self.attempt(repo, ticket, workers, step, meter)?;
        assert!(!observed.timed_out || !observed.clean_suite);
        self.baseline = observed.baseline;
        if !matches!(observed.reply, Reply::Verify { .. }) {
            return Ok(Some(RebaseOutcome::Stale));
        }
        if observed.reply.repair_failed() {
            ensure!(!observed.timed_out, "rebase verification timed out");
            return Ok(Some(RebaseOutcome::Stale));
        }
        Ok((!observed.clean_suite).then_some(RebaseOutcome::Parked))
    }

    fn overlaps(&self, repo: &Repo, trace: &Trace, current: &str) -> Result<bool> {
        assert_eq!(self.plan.target, trace.run.target);
        assert!(sha(current));
        let diff = repo.git(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &trace.run.base.head,
            current,
        ])?;
        let moved: std::collections::BTreeSet<&str> = diff.split_terminator('\0').collect();
        Ok(self.paths.iter().any(|path| moved.contains(path.as_str()))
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
            paths,
            tree,
            ..
        } = self;
        assert_eq!(job.id, trace.run.id);
        assert_eq!(trace.run.target, plan.target);
        ensure!(
            plan.base.head == current && repo.base()? == plan.base,
            "base changed during rebase"
        );
        ensure!(repo.binding()? == *policy, "policy changed during rebase");
        let (new_branch, new_commit) = if job.base == current && job.tree == tree {
            (job.branch.clone(), job.commit.clone())
        } else {
            repo.publish_tree(&plan.base, &tree, &paths[0], job.id)?
        };
        let new_tree = repo.git(&["rev-parse", &format!("{new_commit}^{{tree}}")])?;
        assert_eq!(new_tree, tree);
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
            t.changed = paths;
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
