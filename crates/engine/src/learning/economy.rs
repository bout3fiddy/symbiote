use super::Proven;
use crate::{Trace, journal::Stage, line::AGENT};
use std::collections::BTreeMap;
use symbiote_core::economy::{Economy, Episode, Turn, price};
use symbiote_core::{
    Action, HARNESS_EPOCH, Outcome,
    knobs::Effort,
    standing::{pressure, weight},
};

const RECENT: f64 = 64.0;

#[derive(Default)]
pub(crate) struct Episodes(Vec<(u64, Episode)>);

impl Episodes {
    pub(crate) fn record(&mut self, trace: &Trace, proven: &Proven, now_ms: u64, need: f64) {
        let Some(end) = trace.finished_ms else { return };
        let age = weight(now_ms.saturating_sub(end));
        if let Some(run) = trace.episode((age, pressure(need)), proven) {
            assert_eq!(trace.run.id, run.id);
            assert!(trace.outcome.is_some());
            self.0.push((end, run));
        }
    }

    pub(crate) fn economy(
        mut self,
        starts: &BTreeMap<String, [u8; 2]>,
        seed: Option<u64>,
    ) -> Economy {
        let order = |(end, run): &(u64, Episode)| std::cmp::Reverse((*end, run.id));
        self.0.sort_unstable_by_key(order);
        assert!(self.0.is_sorted_by_key(order));
        assert!(self.0.len() <= symbiote_core::economy::EPISODES_MAX);
        let episodes = self.0.into_iter().enumerate().map(|(newer, (_, mut run))| {
            run.recent = 0.5_f64.powf(newer as f64 / RECENT);
            run
        });
        Economy::new(episodes.collect(), starts, seed)
    }
}

impl Trace {
    fn outcome_for_writers(
        &self,
        stages: &[&Stage],
        end: Outcome,
        proven: &Proven,
    ) -> (bool, bool) {
        assert!(!stages.is_empty());
        let writers = stages.iter().filter(|stage| stage.is_draft());
        let mut writers = writers.map(|stage| stage.meter.model.as_deref().unwrap_or_default());
        let is_ours = !writers.any(|writer| ["", AGENT].contains(&writer));
        let fate = self.fate(proven);
        let is_landed = is_ours && fate.is_landed && !fate.is_false && !fate.is_broken;
        let is_lost = matches!(
            end,
            Outcome::NoRepair | Outcome::Regression | Outcome::Rejected
        );
        let is_told = is_ours && !fate.is_false && (is_landed || is_lost || fate.is_broken);
        assert!(!is_landed || is_ours);
        assert!(!is_landed || is_told);
        (is_landed, is_told)
    }

    fn episode(&self, (weight, pressure): (f64, f64), proven: &Proven) -> Option<Episode> {
        let end = self.outcome.filter(|end| *end != Outcome::Ready)?;
        if self.harness_epoch < HARNESS_EPOCH {
            return None;
        }
        let stages = self.prior_attempts.iter().chain(&self.stages);
        let mut stages: Vec<_> = stages.filter(|stage| !stage.is_search()).collect();
        if stages.is_empty() {
            return None;
        }
        stages.sort_by_key(|stage| stage.started_ms);
        let (is_landed, is_told) = self.outcome_for_writers(&stages, end, proven);
        let (mut spent, mut turns) = (0.0, Vec::<Turn>::new());
        let (mut word, mut is_refused) = (None, false);
        let mut pending = 0.0;
        for stage in stages {
            if stage.action == Action::Judge && stage.result == "approved" {
                word = stage.meter.effort;
            }
            let mut active = stage.action != Action::Repair;
            let bills = stage.meter.bills();
            for (at, bill) in bills.iter().enumerate() {
                let writer = bill.writer().filter(|_| is_told && stage.is_draft());
                let is_same = |last: &Turn| !is_refused && Some(&last.writer) == writer;
                if let Some(writer) = writer.filter(|_| !turns.last().is_some_and(is_same)) {
                    let stands_in = !std::mem::take(&mut is_refused) && !turns.is_empty();
                    turns.push(Turn {
                        writer: writer.clone(),
                        harm: proven.grade(self),
                        effort: bill.level(),
                        word,
                        cost: 0.0,
                        stands_in,
                    });
                }
                let usd = bill.estimated_nano_usd.unwrap_or_default() as f64 / 1e9;
                let minutes = if at + 1 == bills.len() {
                    stage.minutes()
                } else {
                    0.0
                };
                spent += price(usd, minutes);
                let mut cost = price(usd * pressure, minutes);
                if writer.is_some() {
                    cost += std::mem::take(&mut pending);
                    active = true;
                }
                if !active {
                    pending += cost;
                } else if let Some(turn) = turns.last_mut() {
                    turn.cost += cost;
                }
            }
            is_refused |= stage.is_refusal();
        }
        assert!(spent.is_finite() && spent >= 0.0);
        assert!(is_told || turns.is_empty());
        assert!(turns.first().is_none_or(|first| !first.stands_in));
        assert!(turns.iter().all(|turn| !turn.writer.is_empty()));
        assert!(turns.iter().all(|turn| turn.cost.is_finite()));
        Some(Episode {
            id: self.run.id,
            weight,
            recent: 1.0,
            is_landed,
            spent,
            turns,
        })
    }
}

impl Stage {
    fn is_draft(&self) -> bool {
        let is_draft = self.action == Action::Repair && self.is_done();
        assert!(!is_draft || self.duration_ms.is_some());
        is_draft
    }

    pub(crate) fn writers(&self) -> impl Iterator<Item = (&String, Effort)> {
        let bills = self.meter.bills();
        assert!(!bills.is_empty());
        assert!(self.started_ms > 0);
        let writers = bills
            .iter()
            .filter_map(|bill| Some((bill.writer()?, bill.level())));
        writers.filter(|_| self.is_draft())
    }

    fn is_search(&self) -> bool {
        assert!(self.started_ms > 0);
        matches!(self.action, Action::Baseline | Action::Hunt) || self.action.is_front()
    }

    fn minutes(&self) -> f64 {
        let ms = self
            .duration_ms
            .filter(|_| self.is_done() || self.action == Action::Repair);
        let minutes = ms.unwrap_or_default() as f64 / 60_000.0;
        assert!(!self.is_search());
        assert!(minutes.is_finite());
        assert!(minutes >= 0.0);
        minutes
    }
}
