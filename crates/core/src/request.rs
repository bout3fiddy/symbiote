use crate::pace::DAY_MS;
use serde::{Deserialize, Serialize};

pub const OPEN_MAX: usize = 32;
pub const CALL_MS_MAX: u64 = 16 * 60_000;
pub const LISTED_MS: u64 = 5_000;
pub const SURE_MS: u64 = 2 * LISTED_MS;
pub const EARLY_MS: u64 = 1_000;
pub const HOLD_NANO_USD: u64 = 250_000_000;
const LOOK_MS: u64 = 2_000;
const LOOK_MS_MAX: u64 = 60_000;
const _: () = {
    assert!(EARLY_MS < LISTED_MS);
    assert!(LOOK_MS < LISTED_MS);
    assert!(SURE_MS < LOOK_MS_MAX);
    assert!(LOOK_MS_MAX < CALL_MS_MAX);
    assert!(CALL_MS_MAX < DAY_MS);
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    pub id: u64,
    pub model: String,
    pub refusals: u32,
    pub at_ms: u64,
    pub closes_ms: u64,
    pub ended_ms: Option<u64>,
    pub is_cut: bool,
    pub charge: Option<Charge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub nano_usd: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Charge {
    Answered(u64),
    Listed(Listed),
    Refused,
    Unknown,
}

impl Charge {
    pub fn nano_usd(&self) -> Option<u64> {
        match self {
            Self::Answered(nano_usd) => Some(*nano_usd),
            Self::Listed(row) => Some(row.nano_usd),
            Self::Refused => Some(0),
            Self::Unknown => None,
        }
    }

    pub fn booked_nano_usd(&self) -> u64 {
        self.nano_usd().unwrap_or(HOLD_NANO_USD)
    }
}

impl Sent {
    pub fn next_look_ms(&self, now: u64) -> u64 {
        assert!(self.charge.is_none());
        let since_ms = now.saturating_sub(self.ended_ms.unwrap_or(self.at_ms));
        now.saturating_add(since_ms.clamp(LOOK_MS, LOOK_MS_MAX))
    }

    pub fn reconcile(&self, rows: Option<&[Listed]>, near: &[Self], now: u64) -> Option<Charge> {
        assert!(self.charge.is_none());
        assert!(near.iter().all(|sent| sent.id != self.id));
        assert!(near.iter().all(|sent| sent.model == self.model));
        let patience_ms = if rows.is_some() { 0 } else { DAY_MS };
        let is_over = now >= self.closes_ms.saturating_add(patience_ms);
        let own = self.own(rows.unwrap_or_default(), near, now);
        own.or_else(|| is_over.then_some(Charge::Unknown))
    }

    fn own(&self, rows: &[Listed], near: &[Self], now: u64) -> Option<Charge> {
        let mut left: Vec<_> = rows.iter().collect();
        for sent in near {
            let paid = left.iter().enumerate();
            let paid = paid.filter_map(|(place, row)| Some((sent.paid_off_ms(row)?, place)));
            if let Some((_, place)) = paid.min() {
                left.swap_remove(place);
            }
        }
        left.retain(|row| self.off_ms(row).is_some());
        let [row] = left[..] else { return None };
        let is_new = now < row.end_ms.saturating_add(SURE_MS);
        let is_contested = near.iter().any(|sent| {
            let is_open = matches!(sent.charge, None | Some(Charge::Unknown));
            let is_over = sent.is_cut || sent.ended_ms.is_some();
            is_open && (is_over || is_new) && sent.began(row)
        });
        let is_early = now
            < self
                .ended_ms
                .unwrap_or(self.at_ms)
                .saturating_add(LISTED_MS);
        assert!(self.began(row));
        (!is_early && !is_contested).then(|| Charge::Listed(row.clone()))
    }

    fn began(&self, row: &Listed) -> bool {
        let earliest_ms = self.at_ms.saturating_sub(EARLY_MS);
        let latest_ms = self.at_ms.saturating_add(LISTED_MS);
        assert!(earliest_ms < latest_ms);
        (earliest_ms..=latest_ms).contains(&row.start_ms)
    }

    fn off_ms(&self, row: &Listed) -> Option<u64> {
        assert!(row.start_ms <= row.end_ms);
        let end_off_ms = self.ended_ms.map_or(0, |end| end.abs_diff(row.end_ms));
        let is_near = self.began(row) && end_off_ms <= LISTED_MS;
        is_near.then(|| self.at_ms.abs_diff(row.start_ms) + end_off_ms)
    }

    fn paid_off_ms(&self, row: &Listed) -> Option<u64> {
        match self.charge.as_ref()? {
            Charge::Listed(own) => (own.id == row.id).then_some(0),
            paid if paid.nano_usd() == Some(row.nano_usd) => self.off_ms(row),
            _ => None,
        }
    }
}
