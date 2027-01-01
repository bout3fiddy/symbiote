use super::Proven;
use crate::{Meter, Trace, journal::Stage, line::AGENT};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::economy::{Episode, TURNS_MAX, Turn, UNTRIED, price};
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
    paid: BTreeMap<u64, f64>,
    earned: [f64; 2],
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
        let Some((mut run, usual)) = trace.episode((age, pressure), proven) else {
            return;
        };
        if let Some(id) = trace.run.bug.filter(|_| trace.run.undo.is_none()) {
            if self.kept.contains(&id) {
                run.points = 0;
            } else if run.points > 0 {
                self.kept.insert(id);
            }
        }
        let caused = proven
            .blamed
            .get(&trace.run.id)
            .filter(|_| run.end == Some(false));
        run.debt = caused
            .into_iter()
            .flatten()
            .filter_map(|caused_bug| self.paid.get(caused_bug))
            .sum();
        assert!(run.debt.is_finite() && run.debt >= 0.0);
        assert!(run.points == 0 || run.end != Some(false));
        assert!(run.turns.iter().all(|turn| turn.cost >= 0.0));
        if let Some(bug) = trace.run.bug {
            *self.paid.entry(bug).or_default() += run.cost;
            self.later.entry(bug).or_default().push(self.runs.len());
        }
        self.earned[0] += run.weight * run.points as f64;
        self.earned[1] += run.weight * usual;
        self.runs.push(run);
    }

    pub(crate) fn points_per_usd(&self) -> f64 {
        let [points, usd] = self.earned;
        assert!(points.is_finite() && points >= 0.0);
        assert!(usd.is_finite() && usd >= 0.0);
        if points > 0.0 && usd > 0.0 {
            points / usd
        } else {
            UNTRIED
        }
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

    fn episode(&self, (weight, pressure): (f64, f64), proven: &Proven) -> Option<(Episode, f64)> {
        if self.harness_epoch < HARNESS_EPOCH {
            return None;
        }
        let mut stages: Vec<_> = self.prior_attempts.iter().chain(&self.stages).collect();
        stages.sort_by_key(|stage| stage.started_ms);
        let drafts = self.outcome_for_writers(&stages, proven);
        let mut tally = TurnTally {
            harm: proven.grade(self),
            collect: drafts.collect,
            pressure,
            ..TurnTally::default()
        };
        for stage in stages {
            tally.add(stage);
        }
        if let Some(last) = tally
            .turns
            .last_mut()
            .filter(|_| drafts.is_told || !tally.is_refused)
        {
            last.cost += tally.pending;
        }
        if !drafts.is_told {
            tally.turns.truncate(tally.refused);
        }
        assert!(drafts.collect || tally.turns.is_empty());
        assert!(tally.turns.iter().all(|turn| turn.cost.is_finite()));
        let usual = price(tally.spent, tally.minutes);
        Some((
            Episode {
                id: self.run.id,
                weight,
                points: u64::from(drafts.is_landed) * tally.harm.quarters(),
                end: drafts.is_told.then_some(drafts.is_landed),
                cost: price(tally.spent * pressure, tally.minutes),
                debt: 0.0,
                refused: 0,
                turns: tally.turns,
            },
            usual,
        ))
    }
}

#[derive(Default)]
struct TurnTally {
    harm: symbiote_core::Severity,
    collect: bool,
    pressure: f64,
    turns: Vec<Turn>,
    refused: usize,
    word: Option<Effort>,
    is_refused: bool,
    pending: f64,
    spent: f64,
    minutes: f64,
}

fn stalled_writer(bill: &Meter) -> Option<&String> {
    assert!(bill.calls.is_empty());
    let is_own = bill.stalled && bill.reason.as_deref() != Some("discarded");
    let writer = bill
        .model
        .as_ref()
        .filter(|model| is_own && !model.is_empty() && model.as_str() != AGENT);
    assert!(writer.is_none_or(|model| !model.is_empty() && model != AGENT));
    writer
}

impl TurnTally {
    fn add(&mut self, stage: &Stage) {
        assert!(self.pressure > 0.0);
        if stage.action == Action::Judge && stage.result == "approved" {
            self.word = stage.meter.effort;
        }
        let mut active = stage.action != Action::Repair;
        let bills = stage.meter.bills();
        let time = stage.minutes();
        self.minutes += time;
        let total_ms = bills
            .iter()
            .filter_map(|bill| bill.duration_ms)
            .fold(0_u64, u64::saturating_add);
        let can_stall = self.collect
            && (stage.is_draft() || stage.action == Action::Repair && stage.result == "error");
        for (at, bill) in bills.iter().enumerate() {
            let stalled = can_stall.then(|| stalled_writer(bill)).flatten();
            let writer = bill
                .writer()
                .filter(|_| self.collect && stage.is_draft())
                .or(stalled);
            let is_same = |last: &Turn| !self.is_refused && Some(&last.writer) == writer;
            if let Some(writer) = writer.filter(|_| !self.turns.last().is_some_and(is_same))
                && self.turns.len() < TURNS_MAX
            {
                let stands_in = !std::mem::take(&mut self.is_refused) && !self.turns.is_empty();
                self.turns.push(Turn {
                    writer: writer.clone(),
                    harm: self.harm,
                    effort: bill.level(),
                    word: self.word,
                    cost: 0.0,
                    stands_in,
                });
            }
            let usd = bill.charged().unwrap_or_default() as f64 / 1e9;
            self.spent += usd;
            let bill_time = if total_ms > 0 {
                time * (bill.duration_ms.unwrap_or(0) as f64 / total_ms as f64)
            } else if at + 1 == bills.len() {
                time
            } else {
                0.0
            };
            let mut cost = price(usd * self.pressure, bill_time);
            if writer.is_some() {
                cost += std::mem::take(&mut self.pending);
                active = true;
            }
            if !active {
                self.pending += cost;
            } else if let Some(turn) = self.turns.last_mut() {
                turn.cost += cost;
            }
        }
        if stage.is_refusal() {
            self.is_refused = true;
            self.refused = self.turns.len();
        }
        assert!(self.turns.len() <= TURNS_MAX);
        assert!(self.refused <= self.turns.len());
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
