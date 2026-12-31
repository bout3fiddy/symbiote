use crate::pace::{DAY_MS, HOUR_MS, RUN_USD};

pub const PERIOD_MS: u64 = 2 * HOUR_MS;
pub const RESERVE: u64 = (RUN_USD * 1e9) as u64;
pub const SEED: u64 = 20;
pub const CAP: u64 = 200;
const HALF_USD: f64 = 8.0 * RUN_USD;
const SURE: f64 = 2.0;
const _: () = {
    assert!(RESERVE > 0);
    assert!(SEED > 0 && SEED < CAP);
    assert!(CAP * 5 == 1000);
    assert!(PERIOD_MS < DAY_MS);
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Evidence {
    pub serious: f64,
    pub usd: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spent {
    pub own: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Earnings {
    pub own: Evidence,
    pub ordinary: Evidence,
    pub permille: u64,
    pub hours: Spent,
    pub day: Spent,
    pub admitted: bool,
}

pub fn strongest<'a>(eligible: &[&'a str], tier: impl Fn(&str) -> u8) -> Vec<&'a str> {
    assert!(!eligible.is_empty());
    let top = eligible.iter().map(|model| tier(model)).max();
    let kept = eligible
        .iter()
        .copied()
        .filter(|model| Some(tier(model)) == top);
    let kept = Vec::from_iter(kept);
    assert!(!kept.is_empty() && kept.len() <= eligible.len());
    kept
}

pub fn earned(
    newest_first: &[(bool, u32, u64)],
    [hours, day]: [Spent; 2],
    since_ms: u64,
) -> Earnings {
    let (mut own, mut ordinary) = (Evidence::default(), Evidence::default());
    let (mut later, mut dry) = (0.0, 0.0);
    for &(special, serious, nano_usd) in newest_first {
        let usd = nano_usd as f64 / 1e9;
        let weight = 0.5f64.powf(later / HALF_USD);
        let sum = if special { &mut own } else { &mut ordinary };
        sum.usd += weight * usd;
        sum.serious += weight * f64::from(serious);
        if special {
            later += usd;
            if own.serious == 0.0 {
                dry = later;
            }
        }
    }
    assert!(own.usd <= later);
    assert!(dry <= later);
    let rate = permille(own, ordinary, dry);
    let probe = since_ms >= DAY_MS && rate < SEED;
    let share = if probe { SEED } else { rate };
    let admitted = admits(hours, day, share, RESERVE);
    assert!(!admitted || share > 0);
    Earnings {
        own,
        ordinary,
        permille: rate,
        hours,
        day,
        admitted,
    }
}

pub fn permille(own: Evidence, ordinary: Evidence, dry: f64) -> u64 {
    assert!(own.serious >= 0.0 && own.usd >= 0.0);
    assert!(ordinary.serious >= 0.0 && ordinary.usd >= 0.0);
    assert!(dry.is_finite() && dry >= 0.0);
    let seed = SEED as f64 * 0.5f64.powf(dry / HALF_USD);
    let lead = if own.serious > 0.0 && own.usd > 0.0 && ordinary.usd > 0.0 {
        let usual = ordinary.serious / ordinary.usd;
        (1.0 - usual * own.usd / own.serious).max(0.0)
    } else {
        0.0
    };
    let sure = own.serious / (own.serious + SURE);
    let share = (seed + (CAP - SEED) as f64 * sure * lead).floor() as u64;
    assert!(share <= CAP);
    share
}

pub fn admits(hours: Spent, day: Spent, share: u64, reserve: u64) -> bool {
    assert!(share <= CAP);
    assert!(reserve > 0);
    assert!(hours.own <= hours.total);
    assert!(day.own <= day.total);
    let fits = |spent: Spent, most: u64| {
        let next = u128::from(spent.own) + u128::from(reserve);
        next * 1000 <= u128::from(spent.total) * u128::from(most)
    };
    fits(hours, CAP) && fits(day, share)
}
