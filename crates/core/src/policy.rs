use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    pub day: u64,
    pub rounds: u32,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Limit {
    ClockMovedBack,
    DailyRounds,
}

impl Budget {
    pub fn reserve(&mut self, day: u64, limit: u32) -> Result<(), Limit> {
        if day < self.day {
            return Err(Limit::ClockMovedBack);
        }
        if day > self.day {
            *self = Self { day, rounds: 0 };
        }
        if self.rounds >= limit {
            return Err(Limit::DailyRounds);
        }
        let used = self.rounds;
        self.rounds += 1;
        assert!(self.rounds > used);
        assert!(self.rounds <= limit);
        assert_eq!(self.day, day);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Land,
    Decline,
    #[default]
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Branch,
    Decline,
    FastForward,
    Stale,
}

pub fn decide(allowed: bool, agent: Option<Decision>, same_base: bool, clean: bool) -> Disposition {
    use Disposition::*;
    if !same_base {
        return Stale;
    }
    let disposition = match agent {
        Some(Decision::Decline) => Decline,
        Some(Decision::Hold) => Branch,
        _ if allowed && clean => FastForward,
        _ => Branch,
    };
    if disposition == FastForward {
        assert!(allowed);
        assert!(clean);
        assert!(matches!(agent, None | Some(Decision::Land)));
    }
    disposition
}

pub fn clean_suite(differential: bool, mut codes: impl Iterator<Item = i32>) -> bool {
    if differential || codes.next() != Some(0) {
        return false;
    }
    codes.all(|code| code == 0)
}
