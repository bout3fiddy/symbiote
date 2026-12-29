use crate::Outcome;

pub const NANO_USD_MAX: u64 = 1_500_000_000;
const RUNS_MAX: usize = 3;
const _: () = {
    assert!(RUNS_MAX > 1);
    assert!(NANO_USD_MAX > 0);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tried {
    pub outcome: Option<Outcome>,
    pub nano_usd: u64,
    pub is_refused: bool,
    pub is_sent_back: bool,
}

pub fn is_miss(outcome: Outcome) -> bool {
    matches!(
        outcome,
        Outcome::NoFinding | Outcome::Unproven | Outcome::Refuted
    )
}

pub fn is_real(outcome: Outcome) -> bool {
    use Outcome::{Disputed, Duplicate, Interrupted, Written};
    !is_miss(outcome) && !matches!(outcome, Disputed | Duplicate | Interrupted | Written)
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
        Outcome::Landed | Outcome::Declined | Outcome::Disputed | Outcome::Duplicate => true,
        Outcome::NoFinding | Outcome::Unproven | Outcome::Refuted => !is_reported,
        Outcome::Written
        | Outcome::Interrupted
        | Outcome::NoRepair
        | Outcome::Regression
        | Outcome::Rejected
        | Outcome::Stale => false,
    };
    assert!(!runs.is_empty());
    assert!(!is_settled || !is_reported || !is_miss(last));
    let rounds = runs.iter().filter(|run| !run.is_refused).count();
    let extra = usize::from(runs.iter().any(|run| run.is_sent_back));
    let is_given_up = rounds >= RUNS_MAX + extra || nano_usd(runs) >= NANO_USD_MAX;
    (is_settled || is_given_up).then_some(last)
}
