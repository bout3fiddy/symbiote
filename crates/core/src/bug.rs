use crate::{Outcome, Severity};
use serde::Deserialize;
use std::cmp::Reverse;

pub const NANO_USD_MAX: u64 = 1_500_000_000;
pub const LINE_MAX: u32 = 65_536;
const RUNS_MAX: usize = 3;
const _: () = {
    assert!(RUNS_MAX > 1);
    assert!(NANO_USD_MAX > 0);
    assert!(LINE_MAX > 10_000);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tried {
    pub outcome: Option<Outcome>,
    pub nano_usd: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Report,
    Redo,
    Find,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Waiting {
    pub id: u64,
    pub kind: Kind,
    pub tries: u64,
    pub severity: Option<Severity>,
}

pub fn line_up(mut waiting: Vec<Waiting>) -> Vec<Waiting> {
    waiting.sort_unstable_by_key(|bug| {
        let is_tried = bug.tries > 0;
        (bug.kind, is_tried, Reverse(bug.severity), bug.id)
    });
    assert!(waiting.is_sorted_by_key(|bug| bug.kind));
    assert!(waiting.iter().all(|bug| bug.id > 0));
    waiting
}

pub fn is_miss(outcome: Outcome) -> bool {
    matches!(
        outcome,
        Outcome::NoFinding | Outcome::Unproven | Outcome::Refuted
    )
}

pub fn is_real(outcome: Outcome) -> bool {
    !is_miss(outcome) && !matches!(outcome, Outcome::Duplicate | Outcome::Interrupted)
}

pub fn nano_usd(runs: &[Tried]) -> u64 {
    let spent = runs.iter().map(|run| run.nano_usd);
    spent.fold(0, u64::saturating_add)
}

pub fn closes(is_reported: bool, runs: &[Tried]) -> Option<Outcome> {
    let is_done = |run: &Tried| run.outcome.is_some_and(|end| end != Outcome::Ready);
    assert!(runs.iter().rev().skip(1).all(is_done));
    let last = runs.last()?.outcome?;
    let is_settled = match last {
        Outcome::Ready => return None,
        Outcome::Landed | Outcome::Declined | Outcome::Duplicate => true,
        Outcome::NoFinding | Outcome::Unproven | Outcome::Refuted => !is_reported,
        Outcome::Interrupted
        | Outcome::NoRepair
        | Outcome::Regression
        | Outcome::Rejected
        | Outcome::Stale => false,
    };
    assert!(!runs.is_empty());
    assert!(!is_settled || !is_reported || !is_miss(last));
    let is_given_up = runs.len() >= RUNS_MAX || nano_usd(runs) >= NANO_USD_MAX;
    (is_settled || is_given_up).then_some(last)
}
