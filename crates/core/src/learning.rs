use crate::Outcome;
use serde::{Deserialize, Serialize};

pub const HARNESS_EPOCH: u32 = 3;
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Lens {
    #[default]
    Break,
    Guards,
    Property,
}

pub struct Hunt {
    pub lens: Lens,
    pub run: u64,
    pub nano_usd: u64,
    pub serious: u32,
    pub weight: f64,
}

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
        if matches!(outcome, Outcome::Interrupted | Outcome::Stale) {
            return;
        }
        let visited_before = self.visited_here;
        self.visits += 1;
        self.visited_here += u32::from(here);
        match outcome {
            Outcome::Landed => self.landed += 1,
            Outcome::Refuted | Outcome::Unproven => self.refuted += 1,
            Outcome::Regression | Outcome::Rejected | Outcome::NoRepair => self.failed_repairs += 1,
            _ => {}
        }
        assert_eq!(self.visited_here > visited_before, here);
        assert!(self.visited_here <= self.visits);
        assert!(self.landed <= self.visits);
        assert!(self.failed_repairs <= self.visits - self.landed);
        match feedback {
            Some(Feedback::Useful) => self.useful += 1,
            Some(Feedback::FalsePositive) => self.false_positives += 1,
            Some(Feedback::Regressed) => self.regressions += 1,
            None => {}
        }
    }
}
