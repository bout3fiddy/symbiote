use super::*;

struct Observation {
    current: String,
    branch: Option<String>,
    gate: Gate,
    next: Next,
}

impl Observation {
    fn early(current: String, gate: Gate, next: Next) -> Result<Self> {
        ensure!(sha(&current), "invalid default branch head");
        assert_eq!(gate == Gate::Running, next == Next::Wait);
        assert_eq!(gate == Gate::Missing, next == Next::Rebase);
        Ok(Self {
            current,
            branch: None,
            gate,
            next,
        })
    }
}

impl Repo {
    pub fn accept<R: Remote>(&self, id: u64, open: impl FnOnce() -> Result<R>) -> Result<Value> {
        self.accept_with(id, open, None)
    }

    pub fn accept_with<R: Remote>(
        &self,
        id: u64,
        open: impl FnOnce() -> Result<R>,
        workers: Option<&mut dyn crate::Workers>,
    ) -> Result<Value> {
        let lock = self.transaction(true)?;
        let mut state = self.state()?;
        let trace = self.trace(id)?.context("unknown run")?;
        ensure!(
            state.active.is_none() && id <= state.sequence,
            "run is not complete"
        );
        let clean_suite = trace.clean_suite();
        let run = trace.run;
        if let Some(receipt) = trace.delivery {
            let job = state.deliveries().find(|j| j.id == id).cloned();
            if let Some(job) = job {
                ensure!(
                    job.policy.repository == receipt.repository
                        && receipt.merged.as_deref()
                            == job
                                .phase
                                .sha()
                                .filter(|_| receipt.outcome == Outcome::Landed),
                    "mismatched delivery receipt"
                );
                state.receipt(job.id, receipt.outcome, receipt.gate);
                state.finish(self, run, receipt.outcome)?;
            }
            return Ok(json!({"id":id,"delivery":receipt,"outcome":receipt.outcome}));
        }
        let job = self.delivery_job(&mut state, &run)?;
        let settled = matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_));
        let recheck = !clean_suite && workers.is_some() && job.phase == Phase::Preparing;
        if !clean_suite && !settled && !recheck {
            return self.end_job(&mut state, &job, run, Outcome::Stale, Gate::Missing);
        }
        let mut remote = open()?;
        let observed = if recheck {
            Observation::early(remote.current(&job.policy)?, Gate::Missing, Next::Rebase)?
        } else {
            self.observe(&job, state.landing.is_some(), &mut remote)?
        };
        if matches!(observed.next, Next::Publish | Next::Merge | Next::Rebase) {
            assert!(clean_suite || recheck);
            assert!(state.suspended.is_none());
        }
        if observed.next == Next::Rebase
            && let Some(workers) = workers
        {
            if job.phase.sha().is_some() {
                let _ = remote.delete_branch(&job.policy, &job.branch);
            }
            return self.advance_rebase(&lock, &mut state, run, job, observed, workers);
        }
        self.advance_delivery(&lock, &mut state, run, job, &mut remote, observed)
    }

    fn advance_rebase(
        &self,
        lock: &File,
        state: &mut State,
        run: Ticket,
        mut job: Delivery,
        observed: Observation,
        workers: &mut dyn crate::Workers,
    ) -> Result<Value> {
        let Observation { current, gate, .. } = observed;
        assert_eq!(state.delivery.as_ref(), Some(&job));
        assert_eq!(job.id, run.id);
        assert_eq!(job.base, run.base.head);
        let policy = job.policy.clone();
        ensure!(
            self.binding()? == policy && self.clean()?,
            "policy or checkout changed"
        );
        let outcome =
            match self.rebase_delivery(lock, state, &mut job, &current, &policy, workers)? {
                RebaseOutcome::Rebased => {
                    assert_eq!(job.base, current);
                    assert_eq!(job.phase, Phase::Preparing);
                    self.write_allowed(&job)?;
                    self.save_job(state, &job)?;
                    return Ok(json!({"pending":job,"gate":gate}));
                }
                RebaseOutcome::Rejected => Outcome::Rejected,
                RebaseOutcome::Stale => Outcome::Stale,
                RebaseOutcome::Refused(reason) => {
                    return self.refuse(state, &job, run, gate, &reason);
                }
            };
        self.end_job(state, &job, run, outcome, gate)
    }

    fn delivery_job(&self, state: &mut State, run: &Ticket) -> Result<Delivery> {
        ensure!(
            state.suspended.is_none(),
            "delivery paused after failed main checks"
        );
        if let Some(job) = state.deliveries().find(|j| j.id == run.id) {
            ensure!(job.matches_run(run), "pending identity mismatch");
            return Ok(job.clone());
        }
        ensure!(state.delivery.is_none(), "another proposal is pending");
        let job = Delivery::prepare(self, run, self.binding()?)?;
        self.write_allowed(&job)?;
        self.save_job(state, &job)?;
        assert_eq!(job.id, run.id);
        assert_eq!(job.base, run.base.head);
        assert_eq!(state.delivery.as_ref().map(|j| j.id), Some(run.id));
        assert!(state.queue.iter().all(|j| j.id != run.id));
        Ok(job)
    }

    fn write_allowed(&self, job: &Delivery) -> Result<Bundle> {
        let id = job.id;
        let bundle = self.bundle(id)?;
        ensure!(
            bundle.allowed
                && self.binding()? == job.policy
                && bundle.tree == job.tree
                && self.clean()?,
            "policy, tree or checkout changed"
        );
        Ok(bundle)
    }

    fn observe(
        &self,
        job: &Delivery,
        landing: bool,
        remote: &mut impl Remote,
    ) -> Result<Observation> {
        let policy = &job.policy;
        let own = match &job.phase {
            Phase::Checking(_) if landing => Gate::Running,
            Phase::Checking(head) => remote.checks(policy, &job.branch, head)?,
            Phase::Monitoring(head) => remote.checks(policy, &policy.branch, head)?,
            _ => Gate::Missing,
        };
        if own == Gate::Running {
            return Observation::early(job.base.clone(), own, Next::Wait);
        }
        let current = remote.current(policy)?;
        ensure!(sha(&current), "invalid default branch head");
        if !matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_)) && current == job.base {
            self.write_allowed(job)?;
        }
        let ancestor = match &job.phase {
            Phase::Merging(head) if current != job.base && current != *head => {
                remote.contains(policy, head, &current)?
            }
            _ => false,
        };
        let branch = if matches!(job.phase, Phase::Publishing(_) | Phase::Checking(_)) {
            remote.branch(policy, &job.branch)?
        } else {
            None
        };
        let gate = match &job.phase {
            Phase::Checking(head) if current == job.base && branch.as_ref() == Some(head) => {
                if own == Gate::Passed
                    && remote.checks(policy, &policy.branch, &job.base)? != Gate::Passed
                {
                    Gate::Running
                } else {
                    own
                }
            }
            Phase::Preparing | Phase::Checking(_) => {
                remote.checks(policy, &policy.branch, &current)?
            }
            _ => own,
        };
        let next = job
            .phase
            .decide(&job.base, &current, branch.as_deref(), gate, ancestor);
        assert!(next != Next::Publish || current == job.base);
        assert!(next != Next::Merge || gate == Gate::Passed);
        assert!(next != Next::Merge || !landing);
        if next == Next::Check {
            assert!(matches!(job.phase, Phase::Publishing(_)));
            assert_eq!(job.phase.sha(), branch.as_deref());
        }
        if next == Next::Rebase {
            assert_ne!(job.base, current);
            assert!(matches!(job.phase, Phase::Checking(_) | Phase::Preparing));
        }
        Ok(Observation {
            current,
            branch,
            gate,
            next,
        })
    }

    fn advance_delivery(
        &self,
        lock: &File,
        state: &mut State,
        run: Ticket,
        mut job: Delivery,
        remote: &mut impl Remote,
        observed: Observation,
    ) -> Result<Value> {
        let policy = job.policy.clone();
        let Observation {
            branch, gate, next, ..
        } = observed;
        assert_eq!(job.id, run.id);
        assert_eq!(job.base, run.base.head);
        let pending = |job: &Delivery| json!({"pending":job,"gate":gate});
        if gate == Gate::Failed
            && matches!(next, Next::Reject | Next::Learn)
            && self.try_again(state, &mut job, remote)?
        {
            return Ok(json!({"pending":job,"gate":Gate::Running,"rerun":true}));
        }
        if matches!(next, Next::Wait | Next::Merge)
            && matches!(job.phase, Phase::Checking(_))
            && let Some(reason) = self.refusal(lock, state, &mut job)?
        {
            let _ = remote.delete_branch(&policy, &job.branch);
            return self.refuse(state, &job, run, gate, &reason);
        }
        match next {
            Next::Publish => self.publish_candidate(state, &mut job, remote)?,
            Next::Check => job.phase = Phase::Checking(branch.context("missing branch")?),
            Next::Merge => {
                let head = branch.context("missing candidate")?;
                self.merge_candidate(state, &mut job, remote, head)?;
            }
            Next::Monitor => {
                job.phase =
                    Phase::Monitoring(job.phase.sha().context("missing merged revision")?.into())
            }
            Next::Learn => {
                assert!(matches!(job.phase, Phase::Monitoring(_)));
                assert!(matches!(gate, Gate::Passed | Gate::Failed));
                let _ = remote.delete_branch(&policy, &job.branch);
                return self.end_job(state, &job, run, Outcome::Landed, gate);
            }
            Next::Reject => {
                let head = job.phase.sha().context("missing checked revision")?;
                let ask = || Ok(remote.failure(&policy, &job.branch, head));
                let reason = self.unlocked(lock, state, &job, ask)?;
                let _ = remote.delete_branch(&policy, &job.branch);
                let closed = self.end_job(state, &job, run.clone(), Outcome::Rejected, gate)?;
                if let Ok(Some(reason)) = reason {
                    self.explain(state, &run, &reason)?;
                }
                assert_eq!(closed["outcome"], "rejected");
                return Ok(closed);
            }
            Next::Rebase | Next::Stale => {
                return self.end_job(state, &job, run, Outcome::Stale, gate);
            }
            Next::Uncertain => bail!("uncertain GitHub write, inspect the remote before resuming"),
            Next::Wait => return Ok(pending(&job)),
        }
        self.save_job(state, &job)?;
        Ok(pending(&job))
    }

    fn try_again(
        &self,
        state: &mut State,
        job: &mut Delivery,
        remote: &mut impl Remote,
    ) -> Result<bool> {
        let merged = matches!(job.phase, Phase::Monitoring(_));
        assert!(merged || matches!(job.phase, Phase::Checking(_)));
        let head = job
            .phase
            .sha()
            .context("missing checked revision")?
            .to_owned();
        assert_ne!(head, job.base);
        let name = if merged {
            &job.policy.branch
        } else {
            &job.branch
        };
        let rerun = remote.rerun(&job.policy, name, &head)?;
        if merged || job.refused.is_some() {
            return Ok(rerun);
        }
        job.refused = Some(head);
        if !rerun {
            job.phase = Phase::Preparing;
        }
        self.save_job(state, job)?;
        assert!(job.refused.is_some());
        assert!(rerun == job.phase.sha().is_some());
        Ok(true)
    }

    fn refusal(
        &self,
        lock: &File,
        state: &mut State,
        job: &mut Delivery,
    ) -> Result<Option<String>> {
        assert!(matches!(job.phase, Phase::Checking(_)));
        if job.verified_tree() == Some(job.tree.as_str()) {
            return Ok(None);
        }
        let verify = || self.verify_project(&job.policy, &job.tree);
        let refused = self.unlocked(lock, state, job, verify)?;
        if refused.is_none() {
            job.verified_tree = Some(job.tree.clone());
            self.save_job(state, job)?;
        }
        assert!(refused.is_none() || job.verified_tree().is_none());
        assert!(refused.is_some() || job.verified_tree() == Some(job.tree.as_str()));
        Ok(refused)
    }

    fn publish_candidate(
        &self,
        state: &mut State,
        job: &mut Delivery,
        remote: &mut impl Remote,
    ) -> Result<()> {
        assert!(matches!(job.phase, Phase::Preparing));
        let policy = job.policy.clone();
        let bundle = self.write_allowed(job)?;
        let mut open = remote.branch(&policy, &job.branch)?;
        if open.is_some() && open == job.refused {
            remote.delete_branch(&policy, &job.branch)?;
            open = None;
        }
        ensure!(
            remote.current(&policy)? == job.base && open.is_none(),
            "base moved or remote branch already exists"
        );
        let head = remote.stage(&policy, &bundle)?;
        ensure!(sha(&head) && head != job.base, "invalid staged revision");
        ensure!(job.refused.as_ref() != Some(&head), "same refused revision");
        job.phase = Phase::Publishing(head.clone());
        self.save_job(state, job)?;
        assert_eq!(state.delivery.as_ref().map(|j| &j.phase), Some(&job.phase));
        assert_eq!(job.phase.sha(), Some(head.as_str()));
        remote.publish(&policy, &job.branch, &head)?;
        job.phase = Phase::Checking(head);
        Ok(())
    }

    fn merge_candidate(
        &self,
        state: &mut State,
        job: &mut Delivery,
        remote: &mut impl Remote,
        head: String,
    ) -> Result<()> {
        assert!(state.landing.is_none());
        assert!(matches!(job.phase, Phase::Checking(_)));
        assert_eq!(job.phase.sha(), Some(head.as_str()));
        assert_eq!(job.verified_tree(), Some(job.tree.as_str()));
        let policy = job.policy.clone();
        remote.verify(&policy, &head, &job.tree, &job.base)?;
        ensure!(
            remote.checks(&policy, &policy.branch, &job.base)? == Gate::Passed,
            "default branch checks changed"
        );
        self.write_allowed(job)?;
        ensure!(
            remote.current(&policy)? == job.base
                && remote.branch(&policy, &job.branch)?.as_ref() == Some(&head),
            "remote moved"
        );
        job.phase = Phase::Merging(head.clone());
        self.save_job(state, job)?;
        assert_eq!(state.delivery.as_ref().map(|j| &j.phase), Some(&job.phase));
        assert!(matches!(job.phase, Phase::Merging(_)));
        if remote.merge(&policy, &head)? == Merge::Refused {
            job.phase = Phase::Checking(head);
            self.save_job(state, job)?;
            bail!("GitHub refused the merge, review permissions and required checks or withdraw");
        }
        let _ = remote.delete_branch(&policy, &job.branch);
        job.phase = Phase::Monitoring(head);
        assert_eq!(
            job.phase.sha(),
            state.delivery.as_ref().and_then(|j| j.phase.sha())
        );
        Ok(())
    }
}
