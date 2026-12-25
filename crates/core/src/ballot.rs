use crate::{Action, Reply};
use serde::{Deserialize, Serialize};

pub const MAJORITY: usize = 2;
pub const VOTERS_MAX: usize = 2 * MAJORITY - 1;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Supported,
    Ambiguous,
    WrongBehavior,
    WrongInvariant,
    SourcesDisagree,
    Overfit,
    Regression,
    Incomplete,
    Duplicate,
    InvalidProbe,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Vote {
    pub approve: bool,
    pub reason: Option<Reason>,
}

impl Vote {
    pub fn is_valid(&self) -> bool {
        let is_yes = |reason| reason == Reason::Supported;
        self.reason
            .is_none_or(|reason| is_yes(reason) == self.approve)
    }
}

pub fn verdict(job: Action, votes: &[Vote]) -> Option<Reply> {
    assert!(matches!(job, Action::Judge | Action::Review));
    assert!(votes.len() <= VOTERS_MAX);
    assert!(votes.iter().all(Vote::is_valid));
    let is_judge = job == Action::Judge;
    let refusals = votes.iter().filter(|vote| !vote.approve);
    let refused = refusals.clone().count();
    let approved = votes.len() - refused;
    let is_approved = approved == MAJORITY || is_judge && (refused, approved) == (0, 1);
    if !is_approved && refused < MAJORITY {
        assert!(votes.len() < VOTERS_MAX);
        return None;
    }
    let count = |reason| {
        let same = refusals.clone().filter(|vote| vote.reason == Some(reason));
        same.count()
    };
    let agreed = |reason| count(reason) >= MAJORITY;
    Some(if agreed(Reason::InvalidProbe) {
        Reply::InvalidProbe
    } else if is_judge && agreed(Reason::Duplicate) {
        Reply::JudgeDuplicate
    } else if agreed(Reason::WrongInvariant) {
        Reply::WrongInvariant
    } else if count(Reason::WrongInvariant) + count(Reason::SourcesDisagree) >= MAJORITY {
        Reply::SourcesDisagree
    } else if is_judge || agreed(Reason::WrongBehavior) {
        Reply::Judge(is_approved)
    } else {
        Reply::Review(is_approved)
    })
}
