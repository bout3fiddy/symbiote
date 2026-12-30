use super::turn::{Claimed, open_approvals};
use super::*;
use std::collections::BTreeSet;
use symbiote_core::Step;
use symbiote_core::accept::{GROUP_MAX, Priority};

pub(super) const SCAN_MAX: usize = 8;
const REWRITE: &str = "UPDATE line SET body = ?2 WHERE id = ?1 AND state = 'waiting'";
const _: () = assert!(GROUP_MAX >= 1 && GROUP_MAX <= SCAN_MAX);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Member {
    pub(super) row: u64,
    pub(super) sha: String,
    pub(super) tree: String,
}

impl Approval {
    pub(super) fn riders(&self) -> &[Member] {
        assert!(self.group.len() != 1 || self.on.is_some());
        assert!(self.group.len() <= SCAN_MAX);
        &self.group[..self.group.len().saturating_sub(1)]
    }

    pub(super) fn checked_tree(&self) -> &String {
        let tree = self.group.last().map_or(&self.tree, |lead| &lead.tree);
        assert!(sha(tree));
        assert!(self.group.is_empty() || self.phase.sha().is_some());
        tree
    }

    pub(super) fn parent(&self) -> &String {
        let base = self.on.as_ref().map_or(&self.base, |on| &on.sha);
        assert!(sha(base));
        assert_ne!(self.phase.sha(), Some(base.as_str()));
        base
    }

    fn may_share(&self) -> bool {
        assert!(!self.is_merged() || self.proven_on.is_none());
        assert!(self.tries < TRIES_MAX);
        self.tries == 0 && self.refused.is_none()
    }

    fn may_ride(&self, lead: &Self) -> bool {
        assert!(lead.policy.is_some());
        assert!(!lead.is_merged());
        self.phase == Phase::Preparing
            && self.may_share()
            && self.base == lead.base
            && self.policy == lead.policy
    }
}

pub(super) fn carried(open: &[Row]) -> BTreeSet<u64> {
    assert!(open.len() <= OPEN_MAX as usize);
    let mut held = BTreeSet::new();
    for job in open.iter().filter_map(|row| row.approval().ok()) {
        for rider in job.riders() {
            assert!(held.insert(rider.row), "one fix rides twice");
        }
    }
    assert!(held.len() <= open.len() * SCAN_MAX);
    held
}

pub(super) fn still_free(db: &Connection, riders: &[Row]) -> Result<()> {
    assert!(riders.len() < GROUP_MAX);
    for row in riders {
        assert_eq!(row.state, Progress::Waiting);
        ensure!(line::row(db, row.id)? == *row, "a rider went on");
    }
    Ok(())
}

pub(super) fn rewrite(db: &Saving<'_>, id: u64, job: &Approval) -> Result<()> {
    assert!(id > 0);
    let written = db.execute(REWRITE, (id, serde_json::to_string(job)?))?;
    assert!(written <= 1);
    Ok(())
}

fn is_apart(one: &Trace, other: &Trace) -> bool {
    assert_ne!(one.run.id, other.run.id);
    assert!(!one.changed.is_empty());
    let reaches = |from: &Trace, to: &Trace| {
        let own = to.changed.iter().chain(&to.companions);
        let mut own = own.chain([&to.run.target]);
        own.any(|path| from.changed.contains(path))
    };
    one.fingerprint != other.fingerprint && !reaches(one, other) && !reaches(other, one)
}

impl Repo {
    pub(super) fn may_follow(&self, fix: &mut Claimed) -> Result<bool> {
        let Some(row) = &fix.ahead else {
            return Ok(true);
        };
        let job = row.approval()?;
        let Phase::Checking(head) = &job.phase else {
            bail!("the preceding check went on")
        };
        assert_ne!(row.id, fix.row.id);
        assert_eq!(fix.job.phase, Phase::Preparing);
        if job.policy != fix.job.policy {
            return Ok(false);
        }
        if job.parent() != &fix.job.base {
            let Some(on) = &job.on else { return Ok(false) };
            let earlier = self.row(on.row)?;
            if job.base != fix.job.base || earlier.approval()?.phase.sha() != Some(&on.sha) {
                return Ok(false);
            }
        }
        let trace = self.trace(fix.id)?.context("missing trace")?;
        let tree = job.checked_tree();
        if self.is_update(&trace)?
            || !self.is_proven(&trace, &fix.job)?
            || !self.moved(&trace, tree)?.is_empty()
        {
            return Ok(false);
        }
        fix.job.on = Some(Member {
            row: row.id,
            sha: head.clone(),
            tree: tree.clone(),
        });
        Ok(true)
    }

    pub(super) fn stage_group(
        &self,
        fix: &Claimed,
        remote: &mut impl Remote,
        lead: Bundle,
        order: &impl Fn(u64) -> Priority,
    ) -> Result<(String, Vec<Member>, Vec<Row>)> {
        let (rows, mut bundles): (Vec<Row>, Vec<Bundle>) =
            self.riders(fix, order)?.into_iter().unzip();
        bundles.push(lead);
        self.stack(&mut bundles, fix.job.on.as_ref())?;
        let mut head = fix.job.parent().clone();
        let mut group = vec![];
        for (row, bundle) in rows.iter().chain([&fix.row]).zip(&bundles) {
            let parent = head;
            head = remote.stage(&fix.policy, bundle, &parent)?;
            ensure!(
                sha(&head) && head != fix.job.base && head != parent,
                "invalid staged revision"
            );
            group.push(Member {
                row: row.id,
                sha: head.clone(),
                tree: bundle.tree.clone(),
            });
        }
        assert_eq!(group.len(), rows.len() + 1);
        assert_eq!(group.last().map(|member| &member.sha), Some(&head));
        if rows.is_empty() && fix.job.on.is_none() {
            group.clear();
        }
        Ok((head, group, rows))
    }

    fn sharing_trace(&self, id: u64) -> Result<Trace> {
        let mut trace = self.trace(id)?.context("missing trace")?;
        assert_eq!(trace.run.id, id);
        let listed = self.read::<String>(super::rebase::LISTED, [id])?;
        assert!(listed.iter().all(|path| !path.is_empty()));
        trace.companions.extend(listed);
        Ok(trace)
    }

    fn riders(
        &self,
        fix: &Claimed,
        order: &impl Fn(u64) -> Priority,
    ) -> Result<Vec<(Row, Bundle)>> {
        let mut found = vec![];
        if GROUP_MAX == 1 || !fix.job.may_share() {
            return Ok(found);
        }
        let lead = self.sharing_trace(fix.id)?;
        if self.is_update(&lead)? || !self.is_proven(&lead, &fix.job)? {
            return Ok(found);
        }
        let open = open_approvals(&self.store().open()?, None)?;
        let now_ms = crate::now_ms()?;
        let held = carried(&open);
        let shares = |row: &&Row| {
            let is_free = row.state == Progress::Waiting && !held.contains(&row.id);
            let is_due = is_free && row.id != fix.row.id && row.after_ms <= now_ms;
            let is_new = |job: &Approval| job.phase == Phase::Preparing && job.may_share();
            is_due
                && row
                    .approval()
                    .is_ok_and(|job| is_new(job) && job.policy == fix.job.policy)
        };
        let mut ready: Vec<_> = open.iter().filter(shares).collect();
        ready.sort_by_key(|row| (order(row.id), row.id));
        let mut chosen = vec![lead];
        for row in ready.into_iter().take(SCAN_MAX) {
            if chosen.len() == GROUP_MAX {
                break;
            }
            let rode = self.admit(row, &fix.job, &chosen).and_then(|row| {
                let rides = self.rider(&row, &fix.job, &chosen)?;
                Ok(rides.map(|rides| (row, rides)))
            });
            match rode {
                Ok(Some((row, (bundle, trace)))) => {
                    found.push((row, bundle));
                    chosen.push(trace);
                }
                Ok(None) => {}
                Err(why) => eprintln!("Row {} goes alone: {why:#}", row.id),
            }
        }
        assert!(found.len() < GROUP_MAX);
        Ok(found)
    }

    fn rider(&self, row: &Row, lead: &Approval, with: &[Trace]) -> Result<Option<(Bundle, Trace)>> {
        let (id, job) = (row.run.context("missing run")?, row.approval()?);
        assert!(row.outcome.is_none());
        if row.state != Progress::Waiting || !job.may_ride(lead) {
            return Ok(None);
        }
        let Some(trace) = self.may_join(id, job, with)? else {
            return Ok(None);
        };
        if !self.is_proven(&trace, job)? {
            return Ok(None);
        }
        if let Some(on) = &lead.on
            && !self.moved(&trace, &on.tree)?.is_empty()
        {
            return Ok(None);
        }
        let mut job = job.clone();
        if lead.phase != Phase::Preparing {
            job.on.clone_from(&lead.on);
        }
        Ok(Some((self.write_allowed(id, &job)?, trace)))
    }

    fn may_join(&self, id: u64, job: &Approval, with: &[Trace]) -> Result<Option<Trace>> {
        let trace = self.sharing_trace(id)?;
        assert!(with.iter().all(|other| other.run.id != id));
        let is_apart = with.iter().all(|other| is_apart(other, &trace));
        let joins = trace.clean_suite() && job.matches_run(&trace.run) && is_apart;
        Ok((joins && !self.is_update(&trace)?).then_some(trace))
    }

    pub(super) fn is_update(&self, trace: &Trace) -> Result<bool> {
        assert!(trace.run.id > 0);
        assert!(trace.run.bug.is_none_or(|bug| bug > 0));
        let own = trace.run.bug.map(|bug| self.row(bug)).transpose()?;
        assert!(own.as_ref().is_none_or(|row| row.id > 0));
        Ok(own.is_some_and(|row| row.bug().is_ok_and(|bug| bug.update.is_some())))
    }

    fn is_proven(&self, trace: &Trace, job: &Approval) -> Result<bool> {
        assert!(job.matches_run(&trace.run));
        assert!(!job.is_merged());
        let is_tested = self.is_tested(trace)?;
        if !is_tested || job.proven_on.is_none() {
            return Ok(is_tested);
        }
        let step = self.recheck_step(trace, job)?;
        Ok(matches!(step, Some(Step::Publish(_))))
    }

    fn admit(&self, row: &Row, lead: &Approval, with: &[Trace]) -> Result<Row> {
        let (id, job) = (row.run.context("missing run")?, row.approval()?);
        assert!(row.outcome.is_none());
        let moved = job.base != lead.base;
        if !moved && job.proven_on.is_none() {
            return Ok(row.clone());
        }
        let Some(trace) = self.may_join(id, job, with)? else {
            return Ok(row.clone());
        };
        if !self.is_tested(&trace)? || moved && !self.keeps_proof(&trace, &lead.base)? {
            return Ok(row.clone());
        }
        let mut fix = Claimed {
            ahead: None,
            displaced: None,
            id,
            policy: job.policy.clone().context("missing policy")?,
            job: job.clone(),
            row: row.clone(),
        };
        if job.proven_on.is_some() {
            let Some(Step::Publish(proven)) = self.recheck_step(&trace, job)? else {
                return Ok(row.clone());
            };
            self.rechecked(&mut fix, &trace, &proven)?;
        }
        if moved {
            self.rebase_delivery(&mut fix, &lead.base)?;
        }
        Ok(fix.row)
    }

    fn stack(&self, bundles: &mut [Bundle], on: Option<&Member>) -> Result<()> {
        assert!((1..=SCAN_MAX).contains(&bundles.len()));
        let mut under = on.map_or(&bundles[0].base_tree, |on| &on.tree).clone();
        for bundle in bundles {
            if bundle.base_tree != under {
                bundle.tree = self.stage_tree(&under, &bundle.files)?;
                bundle.base_tree = under;
            }
            under = bundle.tree.clone();
        }
        assert!(sha(&under));
        Ok(())
    }

    pub(super) fn verify_links(
        &self,
        fix: &Claimed,
        remote: &mut impl Remote,
        head: &str,
    ) -> Result<()> {
        let (policy, job) = (&fix.policy, &fix.job);
        assert_eq!(job.phase.sha(), Some(head));
        if job.group.is_empty() {
            return remote.verify(policy, head, &job.tree, &job.base);
        }
        self.revalidate(fix).context(Unfit(fix.id))?;
        let mut parent = job.parent();
        for member in &job.group {
            remote.verify(policy, &member.sha, &member.tree, parent)?;
            parent = &member.sha;
        }
        assert_eq!(parent, head);
        Ok(())
    }

    fn revalidate(&self, fix: &Claimed) -> Result<()> {
        let mut bundles = vec![];
        let mut chosen = vec![self.sharing_trace(fix.id)?];
        for rider in fix.job.riders() {
            let found = self.rider(&self.row(rider.row)?, &fix.job, &chosen)?;
            let (bundle, trace) = found.context("a rider changed")?;
            chosen.push(trace);
            bundles.push(bundle);
        }
        assert_eq!(chosen.len(), bundles.len() + 1);
        bundles.push(self.write_allowed(fix.id, &fix.job)?);
        self.stack(&mut bundles, fix.job.on.as_ref())?;
        assert_eq!(bundles.len(), fix.job.group.len());
        let mut both = bundles.iter().zip(&fix.job.group);
        ensure!(
            both.all(|(now, then)| now.tree == then.tree),
            "another tree"
        );
        Ok(())
    }

    pub(super) fn release(&self, fix: &mut Claimed, is_alone: bool, is_moved: bool) -> Result<()> {
        let head = fix.job.phase.sha().context("nothing in flight")?.to_owned();
        let riders = fix.job.riders().to_vec();
        assert!(riders.len() < SCAN_MAX);
        fix.job.unpublish();
        assert!(fix.job.group.is_empty());
        fix.save(self, |db| {
            for (nr, rider) in riders.iter().enumerate() {
                let mut job = line::row(db, rider.row)?.approval()?.clone();
                if is_alone {
                    job.refused = Some(head.clone());
                }
                if is_moved && nr + 1 == riders.len() {
                    job.phase = Phase::Publishing(rider.sha.clone());
                    if nr > 0 {
                        job.group.clone_from(&riders);
                    }
                }
                rewrite(db, rider.row, &job)?;
            }
            Ok(())
        })?;
        assert_eq!(fix.job.phase, Phase::Preparing);
        Ok(())
    }
}
