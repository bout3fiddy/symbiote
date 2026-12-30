use crate::Severity;

pub const PERIOD_MS: u64 = 2 * 60 * 60 * 1000;

pub struct Share {
    pub floor: u8,
    pub ceiling: u8,
    pub reward: Severity,
}

#[derive(Default)]
pub struct Earnings {
    pub percent: u8,
    pub limit: u64,
    pub spent: u64,
}

impl Share {
    pub fn earned(
        &self,
        events: impl IntoIterator<Item = (u64, u64, u64, Option<Severity>)>,
    ) -> Earnings {
        assert!(self.floor > 0 && self.floor <= self.ceiling);
        assert!(self.ceiling <= 100);
        let mut earned = Earnings {
            percent: self.floor,
            ..Earnings::default()
        };
        let mut dry = 0u64;
        for (total, spent, cost, confirmed) in events {
            earned.spent = spent;
            dry = dry.saturating_add(cost);
            if confirmed == Some(self.reward) {
                earned.percent = earned.percent.saturating_mul(2).min(self.ceiling);
                dry = 0;
            } else if cost > 0 && dry >= portion(total, earned.percent) {
                earned.percent = (earned.percent / 2).max(self.floor);
                dry = 0;
            }
            earned.limit = portion(total, earned.percent);
        }
        assert!((self.floor..=self.ceiling).contains(&earned.percent));
        earned
    }
}

fn portion(total: u64, percent: u8) -> u64 {
    assert!(percent <= 100);
    let value = (u128::from(total) * u128::from(percent) / 100) as u64;
    assert!(value <= total);
    value
}
