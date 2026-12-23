use super::*;

impl State {
    pub fn deliveries(&self) -> impl Iterator<Item = &Delivery> {
        assert!(
            self.landing
                .as_ref()
                .is_none_or(|job| matches!(job.phase, Phase::Monitoring(_)))
        );
        assert!(self.delivery.is_some() || self.queue.is_empty());
        self.landing.iter().chain(&self.delivery)
    }

    pub fn open_fixes(&self) -> impl Iterator<Item = &Delivery> {
        assert!(self.queue.iter().all(|job| job.riders.is_empty()));
        let queued = self.queue.iter();
        self.deliveries().chain(queued).flat_map(Delivery::members)
    }

    pub(super) fn is_held(&self) -> bool {
        let count = |job: &Option<Delivery>| job.as_ref().map_or(0, |job| job.members().count());
        let (unsettled, aboard) = (count(&self.landing), count(&self.delivery));
        assert!(self.delivery.is_some() || self.queue.is_empty());
        assert!(self.suspended.is_none_or(|id| id <= self.sequence));
        self.suspended.is_some() || aboard > 0 && !may_merge(unsettled, aboard)
    }

    pub(crate) fn enqueue(&mut self, job: Delivery) {
        assert!(self.open_fixes().all(|open| open.id != job.id));
        assert!(!self.waiting.contains(job.id));
        assert!(self.queue.len() < crate::state::HISTORY_MAX);
        if self.delivery.is_none() {
            self.delivery = Some(job);
        } else {
            self.queue.push(job);
        }
    }

    pub(super) fn track(&mut self, job: &Delivery) {
        let is_aboard = |queued: &Delivery| job.members().any(|member| member.id == queued.id);
        assert!(self.active.is_none());
        assert!(!self.queue.iter().any(is_aboard));
        assert!(self.delivery.as_ref().is_none_or(|old| old.id == job.id));
        self.delivery = Some(job.clone());
        if matches!(job.phase, Phase::Monitoring(_)) {
            let mut landing = job.clone();
            if let Some(earlier) = self.landing.take() {
                landing.absorb(earlier);
            }
            self.landing = Some(landing);
            self.advance(job.id);
            assert!(self.queue.len() < crate::state::HISTORY_MAX);
        }
        assert!(self.deliveries().any(|open| open.id == job.id));
    }

    pub(super) fn renew(&mut self, index: usize, job: &Delivery) {
        assert_eq!(self.queue[index].id, job.id);
        assert_eq!(job.phase, Phase::Preparing);
        self.queue[index] = job.clone();
    }

    pub(super) fn depart(&mut self, riders: &[Delivery]) {
        let waiting = self.queue.len();
        assert!(riders.len() < TRAIN_MAX);
        assert!(riders.iter().all(|job| job.riders.is_empty()));
        self.queue.retain(|job| !riders.contains(job));
        assert_eq!(self.queue.len() + riders.len(), waiting);
    }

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

    pub(super) fn alight(&mut self, id: u64) {
        assert!(self.open_fixes().any(|job| job.id == id));
        for lead in self.landing.iter_mut().chain(&mut self.delivery) {
            lead.riders.retain(|rider| rider.id != id);
        }
        assert!(self.open_fixes().all(|job| job.id != id));
    }

    pub(super) fn receipt(&mut self, id: u64, outcome: Outcome, gate: Gate) {
        if outcome == Outcome::Landed && gate == Gate::Failed {
            self.suspended = Some(id);
        }
        if self.landing.take_if(|job| job.id == id).is_none() {
            if let Some(mut lead) = self.delivery.clone() {
                self.unload(&mut lead, 0);
            }
            self.advance(id);
        }
        assert!(self.deliveries().all(|job| job.id != id));
    }

    pub(super) fn release(&mut self) {
        assert!(self.suspended.is_some_and(|id| id <= self.sequence));
        assert!(self.delivery.is_some() || self.queue.is_empty());
        self.suspended = None;
    }

    fn advance(&mut self, id: u64) {
        assert_eq!(self.delivery.as_ref().map(|j| j.id), Some(id));
        let next = self.queue.first().map(|j| j.id);
        let waiting = self.queue.len();
        self.delivery = if self.queue.is_empty() {
            None
        } else {
            Some(self.queue.remove(0))
        };
        assert_eq!(self.delivery.as_ref().map(|j| j.id), next);
        assert_eq!(
            self.queue.len() + usize::from(self.delivery.is_some()),
            waiting
        );
        assert!(self.queue.iter().all(|job| job.id != id));
    }
}
