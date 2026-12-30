use super::turn::{Claimed, open_approvals};
use super::*;
use std::collections::BTreeSet;
use symbiote_core::Step as Check;
use symbiote_core::{Severity, accept::Priority};

pub(super) const MEMBERS_MAX: usize = 64;
const REWRITE: &str = "UPDATE line SET body = ?2 WHERE id = ?1 AND state = 'waiting'";
const _: () = assert!(MEMBERS_MAX <= OPEN_MAX as usize);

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
        assert!(self.group.len() <= MEMBERS_MAX);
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
        self.tries == 0 && (self.refused.is_none() || self.batch.is_some())
    }

    fn may_ride(&self, lead: &Self) -> bool {
        assert!(lead.policy.is_some());
        assert!(!lead.is_merged());
        self.phase == Phase::Preparing
            && self.may_share()
            && self.batch == lead.batch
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
    assert!(held.len() <= open.len() * MEMBERS_MAX);
    held
}

pub(super) fn still_free(db: &Connection, riders: &[Row]) -> Result<()> {
    assert!(riders.len() < MEMBERS_MAX);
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

fn compatible(one: &Trace, other: &Trace) -> bool {
    assert_ne!(one.run.id, other.run.id);
    assert!(!one.changed.is_empty());
    let reaches = |from: &Trace, to: &Trace| {
        let own = to.changed.iter().chain(&to.companions);
        let mut own = own.chain([&to.run.target]);
        own.any(|path| from.changed.contains(path) && !to.changed.contains(path))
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
        mut lead: Bundle,
        order: &impl Fn(u64) -> Priority,
    ) -> Result<(String, Vec<Member>, Vec<Row>)> {
        let (rows, mut bundles): (Vec<Row>, Vec<Bundle>) =
            self.riders(fix, &mut lead, order)?.into_iter().unzip();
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
        top: &mut Bundle,
        order: &impl Fn(u64) -> Priority,
    ) -> Result<Vec<(Row, Bundle)>> {
        let mut found = vec![];
        if order(fix.row.id).harm.0 == Severity::Critical || !fix.job.may_share() {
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
                && order(row.id).harm.0 != Severity::Critical
                && row.approval().is_ok_and(|job| {
                    is_new(job) && job.batch == fix.job.batch && job.policy == fix.job.policy
                })
        };
        let mut ready: Vec<_> = open.iter().filter(shares).collect();
        ready.sort_by_key(|row| (order(row.id), row.id));
        let mut chosen = vec![lead];
        for row in ready {
            if chosen.len() == MEMBERS_MAX {
                break;
            }
            let rode = self.admit(row, &fix.job, &chosen).and_then(|row| {
                let rides = self.rider(&row, &fix.job, &chosen)?;
                Ok(rides.map(|rides| (row, rides)))
            });
            match rode {
                Ok(Some((row, (mut bundle, trace)))) => {
                    let below = found.iter().map(|(_, b)| b);
                    if self.compose(&mut bundle, top, below).is_err() {
                        continue;
                    }
                    found.push((row, bundle));
                    chosen.push(trace);
                }
                Ok(None) => {}
                Err(why) => eprintln!("Row {} goes alone: {why:#}", row.id),
            }
        }
        assert!(found.len() < MEMBERS_MAX);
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
        let fits = with.iter().all(|other| compatible(other, &trace));
        let joins = trace.clean_suite() && job.matches_run(&trace.run) && fits;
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
        Ok(matches!(step, Some(Check::Publish(_))))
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
            id,
            policy: job.policy.clone().context("missing policy")?,
            job: job.clone(),
            row: row.clone(),
        };
        if job.proven_on.is_some() {
            let Some(Check::Publish(proven)) = self.recheck_step(&trace, job)? else {
                return Ok(row.clone());
            };
            self.rechecked(&mut fix, &trace, &proven)?;
        }
        if moved {
            self.rebase_delivery(&mut fix, &lead.base)?;
        }
        Ok(fix.row)
    }

    fn overlay(
        edit: &symbiote_core::Edit,
        runtime: crate::Runtime,
        file: &crate::Patch,
    ) -> Result<crate::Patch> {
        let mut merged = file.clone();
        let test = runtime.is_test(&file.path);
        for change in edit.edits.iter().filter(|change| change.path == file.path) {
            merged.apply(change, test).map_err(anyhow::Error::msg)?;
        }
        if test {
            for title in edit.tests() {
                let added = edit
                    .edits
                    .iter()
                    .any(|e| e.path == file.path && e.after.contains(title));
                ensure!(
                    !added || merged.contents.matches(title).count() == 1,
                    "duplicate test"
                );
            }
        }
        ensure!(merged.contents != file.contents, "no change left");
        assert_eq!(file.path, merged.path);
        assert_eq!(file.mode, merged.mode);
        Ok(merged)
    }

    fn compose<'a>(
        &self,
        next: &mut Bundle,
        top: &mut Bundle,
        below: impl DoubleEndedIterator<Item = &'a Bundle> + Clone,
    ) -> Result<()> {
        assert_ne!(top.ticket.id, next.ticket.id);
        assert_eq!(top.base_tree, next.base_tree);
        let mut edits: Vec<_> = below.clone().map(|b| &b.edit).collect();
        edits.push(&top.edit);
        let mut changes = vec![];
        for file in &mut next.files {
            let touches = |edit: &symbiote_core::Edit| {
                edit.edits
                    .iter()
                    .any(|e| e.path == file.path && !e.before.is_empty())
            };
            if touches(&next.edit) && edits.iter().any(|edit| touches(edit)) {
                let blob = format!("{}:{}", next.base_tree, file.path);
                let bytes = self.bytes(
                    &["cat-file", "blob", &blob],
                    vec![],
                    crate::SOURCE_BYTES_MAX,
                )?;
                let original = String::from_utf8(bytes)?;
                let own = file.spans(&original, &next.edit)?;
                for other in &edits {
                    let others = file.spans(&original, other)?;
                    let clear = |a: &std::ops::Range<usize>| {
                        others.iter().all(|b| a.end <= b.start || b.end <= a.start)
                    };
                    ensure!(own.iter().all(clear), "overlapping edits");
                }
            }
            let mut earlier = below.clone().rev().flat_map(|bundle| &bundle.files);
            if let Some(prior) = earlier.find(|prior| prior.path == file.path) {
                *file = Self::overlay(&next.edit, next.runtime, prior)?;
            }
            if let Some(at) = top.files.iter().position(|own| own.path == file.path) {
                changes.push((at, Self::overlay(&top.edit, top.runtime, file)?));
            }
        }
        for (at, file) in changes {
            assert_eq!(top.files[at].path, file.path);
            top.files[at] = file;
        }
        Ok(())
    }

    fn stack(&self, bundles: &mut [Bundle], on: Option<&Member>) -> Result<()> {
        assert!((1..=MEMBERS_MAX).contains(&bundles.len()));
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
        let mut top = self.write_allowed(fix.id, &fix.job)?;
        for rider in fix.job.riders() {
            let found = self.rider(&self.row(rider.row)?, &fix.job, &chosen)?;
            let (mut bundle, trace) = found.context("a rider changed")?;
            self.compose(&mut bundle, &mut top, bundles.iter())?;
            chosen.push(trace);
            bundles.push(bundle);
        }
        assert_eq!(chosen.len(), bundles.len() + 1);
        bundles.push(top);
        self.stack(&mut bundles, fix.job.on.as_ref())?;
        assert_eq!(bundles.len(), fix.job.group.len());
        let mut both = bundles.iter().zip(&fix.job.group);
        ensure!(
            both.all(|(now, then)| now.tree == then.tree),
            "another tree"
        );
        Ok(())
    }

    pub(super) fn divide(&self, fix: &mut Claimed, told: &Refusal) -> Result<Step> {
        let riders = fix.job.riders();
        assert!(!riders.is_empty());
        assert!(matches!(fix.job.phase, Phase::Checking(_)));
        let ids: Vec<_> = std::iter::once(fix.row.id)
            .chain(riders.iter().map(|one| one.row))
            .collect();
        let (mut named, mut paths) = (vec![], vec![]);
        for (nr, &id) in ids.iter().enumerate() {
            let run = self.row(id)?.run.context("missing run")?;
            let trace = self.trace(run)?.context("missing trace")?;
            let edit = self.sealed(&trace)?.0.edit;
            if edit.tests().into_iter().any(|name| told.mentions(name)) {
                named.push(nr);
            } else if trace.changed.iter().any(|path| told.mentions(path)) {
                paths.push(nr);
            }
        }
        let apart = symbiote_core::accept::partition(ids.len(), &named, &paths);
        fix.job.unpublish();
        fix.job.batch = Some(ids[0]);
        fix.save(self, |db| {
            for (nr, &id) in ids.iter().enumerate().skip(1) {
                let row = line::row(db, id)?;
                ensure!(row.state == Progress::Waiting, "a rider went on");
                let mut job = row.approval()?.clone();
                job.batch = Some(ids[if apart.contains(&nr) { apart[0] } else { 0 }]);
                rewrite(db, id, &job)?;
            }
            Ok(())
        })?;
        Ok(Step::Reruns)
    }

    pub(super) fn release(&self, fix: &mut Claimed, is_alone: bool, is_moved: bool) -> Result<()> {
        let head = fix.job.phase.sha().context("nothing in flight")?.to_owned();
        let riders = fix.job.riders().to_vec();
        assert!(riders.len() < MEMBERS_MAX);
        fix.job.unpublish();
        if is_alone {
            fix.job.batch = None;
        }
        assert!(fix.job.group.is_empty());
        fix.save(self, |db| {
            for (nr, rider) in riders.iter().enumerate() {
                let mut job = line::row(db, rider.row)?.approval()?.clone();
                if is_alone {
                    job.refused = Some(head.clone());
                    job.batch = None;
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

impl Refusal {
    pub(super) fn mentions(&self, name: &str) -> bool {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let has = |line: &str| {
            line.match_indices(name).any(|(at, _)| {
                let left = line[..at].chars().next_back();
                let right = line[at + name.len()..].chars().next();
                !left.is_some_and(word) && !right.is_some_and(word)
            })
        };
        !name.is_empty() && (has(&self.text) || self.tests.iter().any(|test| has(test)))
    }
}
