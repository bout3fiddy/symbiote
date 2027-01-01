use crate::{Outcome, Severity};

pub const NANO_USD_MAX: u64 = 1_500_000_000;

pub const FINDER_REFUSALS: usize = 2;

pub fn finder_turn(bug: u64) -> bool {
    const { assert!(FINDER_REFUSALS < Severity::High.rounds() as usize) };
    assert!(bug > 0);
    bug.is_multiple_of(2)
}

impl Severity {
    pub const fn rounds(self) -> u8 {
        self as u8 + 2
    }

    pub const fn quarters(self) -> u64 {
        match self {
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 8,
            Self::Critical => 16,
        }
    }

    pub const fn refusals(self) -> usize {
        match self {
            Self::Low => 2,
            Self::Medium => 3,
            Self::High => 4,
            Self::Critical => 16,
        }
    }

    pub fn worth(self) -> f64 {
        let worth = self.quarters() as f64 / 4.0;
        assert!(worth.is_finite() && worth > 0.0);
        assert_eq!(worth > 1.0, self >= Self::High);
        worth
    }

    pub const fn limit_nano_usd(self) -> u64 {
        NANO_USD_MAX * self.quarters() / Self::Medium.quarters()
    }
}

const _: () = {
    assert!(Severity::Low.rounds() > 0);
    assert!(Severity::Medium.rounds() == 3);
    assert!(Severity::Critical.rounds() == 5);
    assert!(Severity::Medium.refusals() == Severity::Medium.rounds() as usize);
    assert!(Severity::High.refusals() == Severity::High.rounds() as usize);
    assert!(Severity::Critical.refusals() > Severity::High.refusals());
    assert!(Severity::Critical.limit_nano_usd() <= i64::MAX as u64);
    assert!(Severity::Low.limit_nano_usd() < NANO_USD_MAX);
    assert!(Severity::Medium.limit_nano_usd() == NANO_USD_MAX);
    assert!(Severity::High.limit_nano_usd() > NANO_USD_MAX);
    assert!(Severity::Critical.limit_nano_usd() > Severity::High.limit_nano_usd());
    assert!(NANO_USD_MAX > 0);
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tried {
    pub outcome: Option<Outcome>,
    pub nano_usd: u64,
    pub refusals: usize,
    pub is_refused: bool,
    pub is_sent_back: bool,
    pub is_approved: bool,
}

pub fn rests(outcome: Outcome) -> bool {
    use Outcome::{NoRepair, Regression, Rejected};
    let rests = matches!(outcome, NoRepair | Regression | Rejected);
    assert!(!rests || is_real(outcome));
    rests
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

fn moved(run: &Tried) -> bool {
    run.is_sent_back && run.outcome == Some(Outcome::Stale)
}

pub fn exhausted(runs: &[Tried], harm: Severity) -> bool {
    let conflicts = runs.iter().rev().take_while(|run| moved(run)).count();
    assert!(conflicts <= runs.len());
    assert!(harm.limit_nano_usd() > 0);
    conflicts >= usize::from(crate::REPAIRS_MAX) || nano_usd(runs) >= harm.limit_nano_usd()
}

pub fn is_refused_out(runs: &[Tried], harm: Severity) -> bool {
    assert!(harm.refusals() > 0);
    let Some(last) = runs.last() else {
        return false;
    };
    let mut refusals: usize = 0;
    for run in runs.iter().rev() {
        refusals = refusals.saturating_add(run.refusals);
        if run.is_approved {
            break;
        }
    }
    assert!(refusals >= last.refusals);
    last.outcome.is_none_or(rests) && !last.is_sent_back && refusals >= harm.refusals()
}

pub fn closes(is_reported: bool, runs: &[Tried], harm: Severity) -> Option<Outcome> {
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
    let rounds = runs
        .iter()
        .filter(|run| !run.is_refused && !moved(run))
        .count();
    assert!(rounds <= runs.len());
    let extra = usize::from(runs.iter().any(|run| run.is_sent_back && !moved(run)));
    let is_given_up = rounds >= usize::from(harm.rounds()) + extra
        || is_refused_out(runs, harm)
        || exhausted(runs, harm);
    (is_settled || is_given_up).then_some(last)
}

pub fn can_resume(runs: &[Tried], harm: Severity) -> bool {
    assert!(!runs.is_empty());
    assert!(runs.len() < usize::from(harm.rounds()));
    runs.iter().all(|run| {
        run.outcome == Some(Outcome::Rejected)
            && !run.is_sent_back
            && !run.is_refused
            && run.nano_usd > 0
    }) && closes(false, runs, harm).is_none()
}
