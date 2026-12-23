use super::*;
use std::collections::BTreeSet;
use symbiote_core::accept::may_ride;

struct Reach {
    changed: BTreeSet<String>,
    read: BTreeSet<String>,
}

impl Reach {
    fn meets(&self, other: &Self) -> bool {
        assert!(!self.changed.is_empty() && self.changed.is_subset(&self.read));
        assert!(!other.changed.is_empty() && other.changed.is_subset(&other.read));
        !self.changed.is_disjoint(&other.read) || !other.changed.is_disjoint(&self.read)
    }
}

struct Link {
    head: String,
    tree: String,
}

impl Repo {
    fn reach(&self, id: u64) -> Result<Reach> {
        assert!(id > 0);
        let trace = self.trace(id)?.context("missing trace")?;
        ensure!(!trace.changed.is_empty(), "a fix without changes");
        let changed: BTreeSet<String> = trace.changed.into_iter().collect();
        let mut read = changed.clone();
        read.extend(trace.companions);
        read.insert(trace.run.target);
        assert!(changed.is_subset(&read));
        Ok(Reach { changed, read })
    }

    pub(super) fn board(&self, state: &mut State, lead: &mut Delivery) -> Result<Vec<Bundle>> {
        assert_eq!(lead.phase, Phase::Preparing);
        assert!(lead.tries > 0 || lead.riders.is_empty());
        let mut aboard = vec![self.reach(lead.id)?];
        let mut bundles = vec![];
        for index in 0..state.queue.len() {
            if !may_ride(lead.tries, state.queue[index].tries, aboard.len()) {
                continue;
            }
            let Ok(Some((reach, bundle))) = self.embark(state, index, &lead.base, &aboard) else {
                continue;
            };
            lead.riders.push(state.queue[index].clone());
            aboard.push(reach);
            bundles.push(bundle);
        }
        state.queue.retain(|job| !lead.riders.contains(job));
        assert!(lead.riders.len() < TRAIN_MAX);
        assert!(lead.riders.iter().all(|rider| rider.base == lead.base));
        Ok(bundles)
    }

    fn embark(
        &self,
        state: &mut State,
        index: usize,
        base: &str,
        aboard: &[Reach],
    ) -> Result<Option<(Reach, Bundle)>> {
        assert!((1..TRAIN_MAX).contains(&aboard.len()));
        let mut job = state.queue[index].clone();
        assert_eq!(job.phase, Phase::Preparing);
        let reach = self.reach(job.id)?;
        if aboard.iter().any(|other| other.meets(&reach)) {
            return Ok(None);
        }
        if job.base != base {
            if !self.rebase_delivery(&mut job, base)? {
                return Ok(None);
            }
            state.queue[index] = job.clone();
            self.save(state)?;
        }
        assert_eq!(job.base, base);
        Ok(Some((reach, self.write_allowed(&job)?)))
    }

    pub(super) fn couple(
        &self,
        lead: &mut Delivery,
        bundles: Vec<Bundle>,
        remote: &mut impl Remote,
    ) -> Result<String> {
        assert!(lead.phase == Phase::Preparing && lead.riders.len() < TRAIN_MAX);
        assert_eq!(lead.riders.len(), bundles.len());
        let mut below = None;
        for (rider, bundle) in lead.riders.iter_mut().zip(bundles) {
            let link = self.link(&lead.policy, bundle, below.as_ref(), remote)?;
            rider.phase = Phase::Checking(link.head.clone());
            below = Some(link);
        }
        let bundle = self.write_allowed(lead)?;
        let tip = self.link(&lead.policy, bundle, below.as_ref(), remote)?;
        ensure!(
            lead.refused.as_ref() != Some(&tip.head),
            "same refused revision"
        );
        lead.stacked = below.map(|_| tip.tree);
        assert_eq!(lead.stacked.is_some(), !lead.riders.is_empty());
        Ok(tip.head)
    }

    fn link(
        &self,
        policy: &Policy,
        mut bundle: Bundle,
        below: Option<&Link>,
        remote: &mut impl Remote,
    ) -> Result<Link> {
        assert!(sha(&bundle.tree) && sha(&bundle.base_tree));
        if let Some(below) = below {
            let alone = bundle.tree.clone();
            let names = ["diff", "--name-only", "-z", &bundle.base_tree, &below.tree];
            let earlier = self.git(&names)?;
            let taken = |path: &str| earlier.split_terminator('\0').any(|name| name == path);
            ensure!(
                !bundle.files.iter().any(|file| taken(&file.path)),
                "two fixes in one file"
            );
            bundle.tree = self.stage_tree(&below.tree, &bundle.files)?;
            bundle.base_tree.clone_from(&below.tree);
            bundle.ticket.base.head.clone_from(&below.head);
            assert_ne!(bundle.tree, alone);
        }
        let head = remote.stage(policy, &bundle)?;
        ensure!(
            sha(&head) && head != bundle.ticket.base.head,
            "invalid staged revision"
        );
        Ok(Link {
            head,
            tree: bundle.tree,
        })
    }

    pub(super) fn part(&self, state: &mut State, mut lead: Delivery) -> Result<Value> {
        assert!(!lead.riders.is_empty());
        assert!(matches!(lead.phase, Phase::Checking(_)));
        state.unload(&mut lead, 1);
        lead.failed.clear();
        lead.tries = 1;
        self.save_job(state, &lead)?;
        assert!(state.queue.iter().any(|job| job.tries == 1));
        Ok(json!({"pending":lead,"gate":Gate::Running}))
    }

    pub(super) fn turn_away(
        &self,
        state: &mut State,
        mut lead: Delivery,
        id: u64,
        outcome: Outcome,
        gate: Gate,
    ) -> Result<Value> {
        assert_ne!(outcome, Outcome::Landed);
        if lead.id == id {
            return self.end_job(state, &lead, outcome, gate);
        }
        let index = lead.riders.iter().position(|rider| rider.id == id);
        let rider = lead.riders.remove(index.context("unknown rider")?);
        state.unload(&mut lead, 0);
        assert_eq!(lead.phase, Phase::Preparing);
        let receipt = self.settle(state, &rider, outcome, gate)?;
        Ok(json!({"id":id,"outcome":outcome,"delivery":receipt}))
    }
}

impl State {
    pub(super) fn unload(&mut self, lead: &mut Delivery, tries: u32) {
        assert!(tries < TRIES_MAX);
        assert_eq!(self.delivery.as_ref().map(|job| job.id), Some(lead.id));
        let waiting = self.queue.len() + lead.riders.len();
        let riders = lead.riders.drain(..).map(|rider| Delivery {
            phase: Phase::Preparing,
            tries,
            ..rider
        });
        self.queue.splice(0..0, riders);
        assert_eq!(self.queue.len(), waiting);
        assert!(lead.riders.is_empty());
        lead.stacked = None;
        if let Phase::Checking(head) | Phase::Publishing(head) = &lead.phase {
            lead.refused = Some(head.clone());
            lead.phase = Phase::Preparing;
        }
        self.delivery = Some(lead.clone());
    }
}
