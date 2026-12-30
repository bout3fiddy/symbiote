use crate::pace::DAY_MS;
use serde::{Deserialize, Serialize};

pub const OPEN_MAX: usize = 128;
pub const FLYING_MAX: usize = 32;
pub const CALL_MS_MAX: u64 = 16 * 60_000;
pub const LISTED_MS: u64 = 5_000;
pub const SURE_MS: u64 = 2 * LISTED_MS;
const EARLY_MS: u64 = 1_000;
pub const GROUP_MS: u64 = 10_000;
pub const HOLD_NANO_USD: u64 = 250_000_000;
pub const LOST_NANO_USD: u64 = 20_000_000;
const LOOK_MS: u64 = 2_000;
const LOOK_MS_MAX: u64 = 60_000;
const _: () = {
    assert!(FLYING_MAX < OPEN_MAX);
    assert!(LOST_NANO_USD < HOLD_NANO_USD);
    assert!(EARLY_MS < LISTED_MS);
    assert!(LISTED_MS < GROUP_MS);
    assert!(GROUP_MS < LOOK_MS_MAX);
    assert!(LOOK_MS < LISTED_MS);
    assert!(SURE_MS < LOOK_MS_MAX);
    assert!(LOOK_MS_MAX < CALL_MS_MAX);
    assert!(CALL_MS_MAX < DAY_MS);
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    pub id: u64,
    pub key: String,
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
        self.nano_usd().unwrap_or(LOST_NANO_USD)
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
        let is_close = |row: &&Listed| self.at_ms.abs_diff(row.start_ms) <= GROUP_MS;
        let mut left: Vec<_> = rows.iter().filter(is_close).collect();
        for sent in near {
            let paid = left.iter().enumerate();
            let paid = paid.filter_map(|(place, row)| Some((sent.paid_off_ms(row)?, place)));
            if let Some((_, place)) = paid.min() {
                left.swap_remove(place);
            }
        }
        let over_ms = self.ended_ms.unwrap_or(self.at_ms);
        if now < over_ms.saturating_add(LISTED_MS) {
            return None;
        }
        let (shared, rivals) = self.group(&left, near, now)?;
        assert!(rivals.len() < shared.len());
        let own = shared.iter().filter(|row| self.began(row));
        let turn = rivals.iter().filter(|sent| sent.at_ms < self.at_ms).count();
        let row = own.clone().min_by_key(|row| {
            let is_before = |other: &&&Listed| other.start_ms < row.start_ms;
            let place = shared.iter().filter(is_before).count();
            let off_ms = self.off_ms(row);
            (off_ms.is_none(), place.abs_diff(turn), off_ms)
        })?;
        let is_alike = own.clone().all(|other| other.nano_usd == row.nano_usd);
        is_alike.then(|| Charge::Listed(Listed::clone(row)))
    }

    fn group<'a>(
        &self,
        rows: &[&'a Listed],
        near: &'a [Self],
        now: u64,
    ) -> Option<(Vec<&'a Listed>, Vec<&'a Self>)> {
        let is_own = |row: &&Listed| self.off_ms(row).is_some();
        let mut shared: Vec<_> = rows.iter().copied().filter(is_own).collect();
        for _ in 0..=rows.len() {
            let may_share = |sent: &&Self| shared.iter().any(|row| sent.may_own(row, now));
            let rivals: Vec<_> = near.iter().filter(may_share).collect();
            if rivals.len() < shared.len() {
                assert!(shared.iter().any(|row| self.began(row)));
                return Some((shared, rivals));
            }
            let is_shared =
                |row: &&Listed| self.began(row) || rivals.iter().any(|sent| sent.may_own(row, now));
            let known = shared.len();
            shared = rows.iter().copied().filter(is_shared).collect();
            assert!(shared.len() >= known);
            if shared.len() == known {
                return None;
            }
        }
        None
    }

    fn may_own(&self, row: &Listed, now: u64) -> bool {
        assert!(row.start_ms <= row.end_ms);
        let is_open = matches!(self.charge, None | Some(Charge::Unknown));
        let is_over = self.is_cut || self.ended_ms.is_some();
        let is_new = now < row.end_ms.saturating_add(SURE_MS);
        is_open && (is_over || is_new) && self.began(row)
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
