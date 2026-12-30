use crate::Severity;
use serde::{Deserialize, Serialize};

pub const PERIOD_MS: u64 = 2 * 60 * 60 * 1000;

pub struct Share {
    pub floor: u8,
    pub ceiling: u8,
    pub reward: Severity,
}

#[derive(Serialize, Deserialize)]
pub struct Look {
    pub total: u64,
    pub bills: Vec<(u64, u64)>,
    pub confirmed: Option<(u64, Severity)>,
}

pub struct Earnings {
    pub percent: u8,
    pub total: u64,
    pub limit: u64,
    pub spent: u64,
}

impl Share {
    pub fn earned(&self, now: u64, total: u64, looks: Vec<Look>) -> Earnings {
        assert!(self.floor > 0 && self.floor <= self.ceiling);
        assert!(self.ceiling <= 100);
        let since = now.saturating_sub(PERIOD_MS);
        let mut events = Vec::with_capacity(looks.len());
        let mut spent = 0u64;
        for look in looks {
            let (mut last, mut price) = (0, 0u64);
            for (at, cost) in look.bills {
                last = last.max(at);
                price = price.saturating_add(cost);
                if since < at && at <= now {
                    spent = spent.saturating_add(cost);
                }
            }
            if let Some((at, _)) = look.confirmed.filter(|&(_, grade)| grade == self.reward) {
                events.push((at, true, look.total, 0));
            } else {
                events.push((last, false, look.total, price));
            }
        }
        events.sort_by_key(|&(at, won, ..)| (at, won));
        let (mut percent, mut dry) = (self.floor, 0u64);
        for (_, won, pool, cost) in events.into_iter().take_while(|event| event.0 <= now) {
            dry = dry.saturating_add(cost);
            if won {
                percent = percent.saturating_mul(2).min(self.ceiling);
                dry = 0;
            } else if cost > 0 && dry >= portion(pool, percent) {
                percent = (percent / 2).max(self.floor);
                dry = 0;
            }
        }
        assert!((self.floor..=self.ceiling).contains(&percent));
        Earnings {
            percent,
            total,
            limit: portion(total, percent),
            spent,
        }
    }
}

fn portion(total: u64, percent: u8) -> u64 {
    assert!(percent <= 100);
    let value = (u128::from(total) * u128::from(percent) / 100) as u64;
    assert!(value <= total);
    value
}
