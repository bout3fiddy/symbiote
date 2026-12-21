use crate::Outcome;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Feedback {
    Useful,
    FalsePositive,
    Regressed,
}

#[derive(Default, Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Signals {
    pub prior_fixes: u32,
    pub visits: u32,
    pub visited_here: u32,
    pub landed: u32,
    pub refuted: u32,
    pub regressions: u32,
    pub useful: u32,
    pub false_positives: u32,
    pub failed_repairs: u32,
}

impl Signals {
    pub fn record(&mut self, here: bool, outcome: Outcome, feedback: Option<Feedback>) {
        if matches!(
            outcome,
            Outcome::Interrupted | Outcome::BaselineFailed | Outcome::Stale
        ) {
            return;
        }
        self.visits += 1;
        self.visited_here += u32::from(here);
        match outcome {
            Outcome::Landed => self.landed += 1,
            Outcome::Refuted | Outcome::Unproven => self.refuted += 1,
            Outcome::Regression | Outcome::Rejected | Outcome::NoRepair => self.failed_repairs += 1,
            _ => {}
        }
        match feedback {
            Some(Feedback::Useful) => self.useful += 1,
            Some(Feedback::FalsePositive) => self.false_positives += 1,
            Some(Feedback::Regressed) => self.regressions += 1,
            None => {}
        }
    }

    pub fn priority(&self, changed: bool) -> i32 {
        let weight = |n: u32| n.min(8) as i32;
        i32::from(changed) * 12
            + weight(self.prior_fixes) * 2
            + weight(self.landed) * 3
            + weight(self.useful) * 4
            + weight(self.regressions) * 16
            + weight(self.failed_repairs)
            - weight(self.refuted) * 2
            - weight(self.false_positives) * 12
    }
}
