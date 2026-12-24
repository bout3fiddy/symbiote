use super::*;

impl State {
    pub fn deliveries(&self) -> impl Iterator<Item = &Delivery> {
        assert!(self.landing.iter().all(Delivery::is_merged));
        assert!(self.delivery.is_some() || self.queue.is_empty());
        self.landing.iter().chain(&self.delivery)
    }

    pub fn open_fixes(&self) -> impl Iterator<Item = &Delivery> {
        assert!(self.queue.iter().all(|job| job.phase == Phase::Preparing));
        self.deliveries().chain(&self.queue)
    }

    pub(super) fn is_held(&self) -> bool {
        assert!(self.landing.len() <= UNSETTLED_MAX);
        assert!(self.delivery.is_some() || self.queue.is_empty());
        assert!(self.suspended.is_none_or(|id| id <= self.sequence));
        self.suspended.is_some() || self.landing.len() == UNSETTLED_MAX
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
        assert!(self.queue.iter().all(|queued| queued.id != job.id));
        assert!(self.delivery.as_ref().is_none_or(|old| old.id == job.id));
        self.delivery = Some(job.clone());
        if job.is_merged() {
            assert!(self.landing.len() < UNSETTLED_MAX);
            self.landing.insert(0, job.clone());
            self.advance(job.id);
        }
        assert!(self.deliveries().any(|open| open.id == job.id));
    }

    pub(super) fn earlier(&mut self, id: u64) -> impl Iterator<Item = &mut Delivery> {
        assert!(self.landing.len() <= UNSETTLED_MAX);
        assert!(self.landing.iter().all(Delivery::is_merged));
        assert!(self.landing.iter().any(|fix| fix.id == id));
        self.landing
            .iter_mut()
            .rev()
            .take_while(move |fix| fix.id != id)
    }

    pub(super) fn receipt(
        &mut self,
        job: &Delivery,
        outcome: Outcome,
        gate: Gate,
    ) -> Vec<Delivery> {
        let mut ended = vec![];
        if outcome == Outcome::Landed {
            assert!(matches!(job.phase, Phase::Monitoring(_)));
            assert!(matches!(gate, Gate::Passed | Gate::Failed));
            while let Some(earlier) = self.landing.pop_if(|fix| fix.id != job.id) {
                assert_ne!(earlier.phase.sha(), job.phase.sha());
                ended.push(earlier);
            }
            assert!(ended.iter().all(Delivery::is_merged));
            assert_eq!(self.landing.last().map(|last| last.id), Some(job.id));
            if gate == Gate::Failed {
                self.suspended = Some(job.id);
            }
        }
        let merged = self.landing.len();
        self.landing.retain(|fix| fix.id != job.id);
        if self.landing.len() == merged {
            self.advance(job.id);
        }
        assert!(self.landing.len() <= merged && merged <= UNSETTLED_MAX);
        assert!(self.deliveries().all(|open| open.id != job.id));
        ended.push(job.clone());
        ended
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
