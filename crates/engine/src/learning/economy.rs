use super::Proven;
use crate::{Meter, Trace, journal::Stage, line::AGENT};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::economy::{Episode, Turn, price};
use symbiote_core::{
    Action, HARNESS_EPOCH,
    knobs::Effort,
    standing::{pressure, weight},
};

#[derive(Default)]
pub(crate) struct Episodes {
    pub(crate) runs: Vec<Episode>,
    kept: BTreeSet<u64>,
    later: BTreeMap<u64, Vec<usize>>,
}

impl Episodes {
    pub(crate) fn record(&mut self, trace: &Trace, proven: &Proven, now_ms: u64, need: f64) {
        assert!(self.runs.last().is_none_or(|newer| newer.id > trace.run.id));
        if let Some(bug) = trace.run.bug {
            let refusals = trace.refusals();
            for &at in self.later.get(&bug).into_iter().flatten() {
                self.runs[at].refused += refusals;
            }
        }
        let Some(end) = trace.finished_ms else { return };
        let age = weight(now_ms.saturating_sub(end));
        let pressure = pressure(need);
        let Some(mut run) = trace.episode((age, pressure), proven) else {
            return;
        };
        if let Some(id) = trace.run.bug.filter(|_| trace.run.undo.is_none()) {
            if self.kept.contains(&id) {
                run.points = 0;
            } else if run.points > 0 {
                self.kept.insert(id);
            }
        }
        assert!(run.points == 0 || run.end != Some(false));
        assert!(run.turns.iter().all(|turn| turn.cost >= 0.0));
        if let Some(bug) = trace.run.bug {
            self.later.entry(bug).or_default().push(self.runs.len());
        }
        self.runs.push(run);
    }
}

impl Meter {
    pub(crate) fn charged(&self) -> Option<u64> {
        assert!(self.calls.is_empty());
        assert!(self.reported_usd.is_none_or(|usd| usd >= 0.0));
        let billed = self.reported_usd.map(|usd| (usd * 1e9).round() as u64);
        billed.or(self.estimated_nano_usd)
    }
}

struct Drafts {
    collect: bool,
    is_told: bool,
    is_landed: bool,
}

impl Trace {
    fn outcome_for_writers(&self, stages: &[&Stage], proven: &Proven) -> Drafts {
        let writers = stages.iter().filter(|stage| stage.is_draft());
        let mut writers = writers.map(|stage| stage.meter.model.as_deref().unwrap_or_default());
        let is_ours = !writers.any(|writer| ["", AGENT].contains(&writer));
        let fate = self.fate(proven);
        let is_landed =
            self.run.undo.is_none() && fate.is_landed && !fate.is_false && !fate.is_broken;
        let is_lost = self.outcome.is_some_and(symbiote_core::bug::rests);
        let collect = is_ours && !fate.is_false;
        let is_told = collect && (is_landed || is_lost || fate.is_broken);
        assert!(!is_told || is_ours);
        assert!(!is_landed || !fate.is_false);
        Drafts {
            collect,
            is_told,
            is_landed,
        }
    }

    fn episode(&self, (weight, pressure): (f64, f64), proven: &Proven) -> Option<Episode> {
        if self.harness_epoch < HARNESS_EPOCH {
            return None;
        }
        let mut stages: Vec<_> = self.prior_attempts.iter().chain(&self.stages).collect();
        stages.sort_by_key(|stage| stage.started_ms);
        let drafts = self.outcome_for_writers(&stages, proven);
        let (mut turns, mut refused) = (Vec::<Turn>::new(), 0);
        let harm = proven.grade(self);
        let (mut word, mut is_refused) = (None, false);
        let (mut pending, mut spent, mut minutes) = (0.0, 0.0, 0.0);
        for stage in stages {
            if stage.action == Action::Judge && stage.result == "approved" {
                word = stage.meter.effort;
            }
            let mut active = stage.action != Action::Repair;
            let bills = stage.meter.bills();
            let time = stage.minutes();
            minutes += time;
            for (at, bill) in bills.iter().enumerate() {
                let writer = bill.writer().filter(|_| drafts.collect && stage.is_draft());
                let is_same = |last: &Turn| !is_refused && Some(&last.writer) == writer;
                if let Some(writer) = writer.filter(|_| !turns.last().is_some_and(is_same)) {
                    let stands_in = !std::mem::take(&mut is_refused) && !turns.is_empty();
                    turns.push(Turn {
                        writer: writer.clone(),
                        harm,
                        effort: bill.level(),
                        word,
                        cost: 0.0,
                        stands_in,
                    });
                }
                let usd = bill.charged().unwrap_or_default() as f64 / 1e9;
                spent += usd;
                let time = if at + 1 == bills.len() { time } else { 0.0 };
                let mut cost = price(usd * pressure, time);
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
            if stage.is_refusal() {
                is_refused = true;
                refused = turns.len();
            }
        }
        if let Some(last) = turns.last_mut().filter(|_| drafts.is_told || !is_refused) {
            last.cost += pending;
        }
        if !drafts.is_told {
            turns.truncate(refused);
        }
        assert!(drafts.collect || turns.is_empty());
        assert!(turns.iter().all(|turn| turn.cost.is_finite()));
        Some(Episode {
            id: self.run.id,
            weight,
            points: u64::from(drafts.is_landed) * harm.quarters(),
            end: drafts.is_told.then_some(drafts.is_landed),
            cost: price(spent * pressure, minutes),
            refused: 0,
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

    fn minutes(&self) -> f64 {
        assert!(self.started_ms > 0);
        let work = self.is_done() || self.action == Action::Repair;
        let free = self.action.is_front() || matches!(self.action, Action::Baseline | Action::Hunt);
        let ms = self.duration_ms.filter(|_| work && !free);
        let minutes = ms.unwrap_or_default() as f64 / 60_000.0;
        assert!(minutes.is_finite() && minutes >= 0.0);
        minutes
    }
}
