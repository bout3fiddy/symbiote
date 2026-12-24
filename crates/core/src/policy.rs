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
    pub fn used(&self, day: u64) -> u32 {
        if self.day == day { self.rounds } else { 0 }
    }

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

pub fn clean_suite(differential: bool, mut codes: impl Iterator<Item = i32>) -> bool {
    if differential || codes.next() != Some(0) {
        return false;
    }
    codes.all(|code| code == 0)
}
