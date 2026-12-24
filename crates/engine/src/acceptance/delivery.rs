use super::*;

struct Observation {
    current: String,
    branch: Option<String>,
    own: Gate,
    gate: Gate,
    next: Next,
}

impl Observation {
    fn waiting(job: &Delivery) -> Self {
        Self {
            current: job.base.clone(),
            branch: None,
            own: Gate::Running,
            gate: Gate::Running,
            next: Next::Wait,
        }
    }

    fn settling(&self, job: &Delivery) -> bool {
        assert!(self.next != Next::Merge || self.gate == Gate::Passed);
        matches!(self.next, Next::Wait | Next::Merge) && matches!(job.phase, Phase::Checking(_))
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
        let is_known = job.matches_run(&run);
        let is_fit = clean_suite && is_known;
        if !is_fit && !settled {
            return self.end_job(&mut state, &job, Outcome::Stale, Gate::Missing);
        }
        ensure!(is_known, "pending identity mismatch");
        let mut remote = open()?;
        let answer = self.drive(&lock, &mut state, run, job, &mut remote, workers);
        if !answer.as_ref().is_err_and(|error| error.is::<Unfit>()) {
            return answer;
        }
        eprintln!("{:#}", answer.unwrap_err());
        state = self.state()?;
        let job = state.delivery.clone().context("nothing pending")?;
        assert_eq!(job.id, id);
        let _ = remote.delete_branch(&job.policy, &job.branch);
        let closed = self.end_job(&mut state, &job, Outcome::Stale, Gate::Missing)?;
        assert!(state.open_fixes().all(|open| open.id != id));
        Ok(closed)
    }

    fn drive(
        &self,
        lock: &File,
        state: &mut State,
        run: Ticket,
        mut job: Delivery,
        remote: &mut impl Remote,
        workers: Option<&mut dyn crate::Workers>,
    ) -> Result<Value> {
        assert_eq!(job.id, run.id);
        assert!(state.deliveries().any(|open| *open == job));
        let observed = self.observe(&job, state, remote)?;
        assert!(observed.next != Next::Merge || !state.is_held());
        if let Some(workers) = workers {
            if observed.next == Next::Rebase {
                if job.phase.sha().is_some() {
                    let _ = remote.delete_branch(&job.policy, &job.branch);
                }
                return self.advance_rebase(state, job, observed);
            }
            if observed.settling(&job)
                && let Some(held) = self.recheck_delivery(lock, state, &mut job, workers)?
            {
                let _ = remote.delete_branch(&job.policy, &job.branch);
                return self.end_job(state, &job, held, observed.gate);
            }
            if observed.next == Next::Merge && job.proven_on.is_some() {
                return Ok(json!({"pending":job,"gate":observed.gate}));
            }
        }
        self.advance_delivery(lock, state, run, job, remote, observed)
    }

    fn advance_rebase(
        &self,
        state: &mut State,
        mut job: Delivery,
        observed: Observation,
    ) -> Result<Value> {
        let Observation { current, gate, .. } = observed;
        assert_eq!(state.delivery.as_ref(), Some(&job));
        ensure!(
            self.binding()? == job.policy && self.clean()?,
            "policy or checkout changed"
        );
        job.unpublish();
        assert_ne!(job.base, current);
        if !self.rebase_delivery(&mut job, &current)? {
            return self.end_job(state, &job, Outcome::Stale, gate);
        }
        assert_eq!(job.phase, Phase::Preparing);
        self.write_allowed(&job)?;
        self.save_job(state, &job)?;
        Ok(json!({"pending":job,"gate":gate}))
    }

    fn delivery_job(&self, state: &mut State, run: &Ticket) -> Result<Delivery> {
        if let Some(job) = state.deliveries().find(|j| j.id == run.id) {
            return Ok(job.clone());
        }
        ensure!(state.delivery.is_none(), "another proposal is pending");
        let job = Delivery::prepare(self, run, self.binding()?)?;
        self.write_allowed(&job)?;
        state.waiting.settle(run.id);
        self.save_job(state, &job)?;
        assert_eq!(job.id, run.id);
        assert_eq!(job.base, run.base.head);
        assert_eq!(state.delivery.as_ref().map(|j| j.id), Some(run.id));
        assert!(state.queue.iter().all(|j| j.id != run.id));
        Ok(job)
    }

    pub(super) fn write_allowed(&self, job: &Delivery) -> Result<Bundle> {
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
        state: &State,
        remote: &mut impl Remote,
    ) -> Result<Observation> {
        let policy = &job.policy;
        let own = match &job.phase {
            Phase::Checking(head) => remote.checks(policy, &job.branch, head)?,
            Phase::Monitoring(head) => remote.checks(policy, &policy.branch, head)?,
            _ => Gate::Missing,
        };
        let passed = own == Gate::Passed && matches!(job.phase, Phase::Checking(_));
        if own == Gate::Running || passed && state.is_held() {
            return Ok(Observation::waiting(job));
        }
        let current = remote.current(policy)?;
        ensure!(sha(&current), "invalid default branch head");
        if !matches!(job.phase, Phase::Monitoring(_) | Phase::Merging(_)) && current == job.base {
            self.write_allowed(job)?;
        }
        let ancestor = match &job.phase {
            Phase::Merging(head) | Phase::Monitoring(head)
                if own != Gate::Passed && current != job.base && current != *head =>
            {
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
                let trusted = own != Gate::Passed || state.trusts(job, remote)?;
                if trusted { own } else { Gate::Running }
            }
            Phase::Preparing | Phase::Checking(_) => state.main_gate(policy, &current, remote)?,
            Phase::Monitoring(_) if ancestor => remote.checks(policy, &policy.branch, &current)?,
            _ => own,
        };
        let next = job
            .phase
            .decide(&job.base, &current, branch.as_deref(), gate, ancestor);
        assert!(next != Next::Publish || current == job.base);
        assert!(next != Next::Merge || gate == Gate::Passed);
        assert!(next != Next::Merge || !state.is_held());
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
            own,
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
        let settling = observed.settling(&job);
        let Observation {
            current,
            branch,
            own,
            gate,
            next,
        } = observed;
        assert_eq!(job.id, run.id);
        assert_eq!(job.base, run.base.head);
        let pending = |job: &Delivery| json!({"pending":job,"gate":gate});
        if (gate, next) == (Gate::Failed, Next::Learn)
            && remote.rerun(&policy, &policy.branch, &current)?
        {
            return Ok(json!({"pending":job,"gate":Gate::Running,"rerun":true}));
        }
        if settling && let Some(reason) = self.refusal(lock, state, &mut job)? {
            let _ = remote.delete_branch(&policy, &job.branch);
            return self.refuse(state, &job, &run, gate, &reason);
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
                assert_ne!(own, Gate::Running);
                let earlier = state.landing.iter_mut().rev();
                for fix in earlier.take_while(|fix| fix.id != job.id) {
                    let head = fix.phase.sha().context("missing merged revision")?;
                    fix.own = Some(remote.checks(&policy, &policy.branch, head)?);
                }
                job.own = Some(own);
                let _ = remote.delete_branch(&policy, &job.branch);
                return self.end_job(state, &job, Outcome::Landed, gate);
            }
            Next::Reject => return self.settle_failure(lock, state, run, job, remote),
            Next::Rebase | Next::Stale => {
                return self.end_job(state, &job, Outcome::Stale, gate);
            }
            Next::Retry => match job.phase {
                Phase::Merging(head) => job.phase = Phase::Checking(head),
                _ => job.unpublish(),
            },
            Next::Wait => return Ok(pending(&job)),
        }
        self.save_job(state, &job)?;
        Ok(pending(&job))
    }

    fn settle_failure(
        &self,
        lock: &File,
        state: &mut State,
        run: Ticket,
        mut job: Delivery,
        remote: &mut impl Remote,
    ) -> Result<Value> {
        assert!(matches!(job.phase, Phase::Checking(_)));
        let head = job.phase.sha().context("missing checked revision")?;
        let head = head.to_owned();
        assert_ne!(head, job.base);
        let ask = || Ok(remote.failure(&job.policy, &job.branch, &head));
        let told = self.unlocked(lock, state, &job, ask)?.unwrap_or_default();
        let held = !state.trusts(&job, remote)?;
        let is_final = is_refused(&told.tests, &job.failed, &state.flaky, job.tries, held);
        if !told.tests.is_empty() {
            let earlier = std::mem::replace(&mut job.failed, told.tests);
            let passed = earlier
                .into_iter()
                .filter(|test| !job.failed.contains(test));
            state.record_flaky(passed.collect());
        }
        if is_final {
            let _ = remote.delete_branch(&job.policy, &job.branch);
            let closed = self.end_job(state, &job, Outcome::Rejected, Gate::Failed)?;
            if !told.text.is_empty() {
                self.explain(&run, &told.text)?;
            }
            assert_eq!(closed["outcome"], "rejected");
            return Ok(closed);
        }
        job.tries += 1;
        if !remote.rerun(&job.policy, &job.branch, &head)? {
            job.phase = Phase::Preparing;
        }
        job.refused = Some(head);
        self.save_job(state, &job)?;
        assert_eq!(state.delivery.as_ref(), Some(&job));
        Ok(json!({"pending":job,"gate":Gate::Running,"rerun":true}))
    }

    fn refusal(
        &self,
        lock: &File,
        state: &mut State,
        job: &mut Delivery,
    ) -> Result<Option<String>> {
        assert!(matches!(job.phase, Phase::Checking(_)));
        if job.verified_tree() == Some(&job.tree) {
            return Ok(None);
        }
        let verify = || self.verify_project(&job.policy, &job.tree);
        let refused = self.unlocked(lock, state, job, verify)?;
        if refused.is_none() {
            job.verified_tree = Some(job.tree.clone());
            self.save_job(state, job)?;
        }
        let is_verified = job.verified_tree() == Some(&job.tree);
        assert_eq!(refused.is_none(), is_verified);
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
        assert!(!state.is_held());
        assert!(matches!(job.phase, Phase::Checking(_)));
        assert_eq!(job.phase.sha(), Some(head.as_str()));
        assert_eq!(job.verified_tree(), Some(job.tree.as_str()));
        ensure!(job.proven_on.is_none(), "a moved fix is not proven yet");
        let policy = job.policy.clone();
        remote.verify(&policy, &head, &job.tree, &job.base)?;
        ensure!(state.trusts(job, remote)?, "default branch checks changed");
        self.write_allowed(job)?;
        ensure!(
            remote.current(&policy)? == job.base
                && remote.branch(&policy, &job.branch)?.as_ref() == Some(&head),
            "remote moved"
        );
        job.phase = Phase::Merging(head.clone());
        state.record_flaky(std::mem::take(&mut job.failed));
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
