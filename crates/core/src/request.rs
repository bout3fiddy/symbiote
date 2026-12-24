use serde::{Deserialize, Serialize};

pub const OPEN_MAX: usize = 32;
pub const CALL_MS_MAX: u64 = 16 * 60_000;
pub const LISTED_MS: u64 = 5_000;
pub const SURE_MS: u64 = 2 * LISTED_MS;
pub const EARLY_MS: u64 = 1_000;
pub const LATE_MS: u64 = 10_000;
const LOOK_MS: u64 = 2_000;
const LOOK_MS_MAX: u64 = 60_000;
const _: () = {
    assert!(LOOK_MS < LISTED_MS);
    assert!(SURE_MS < LOOK_MS_MAX);
    assert!(LATE_MS < LOOK_MS_MAX);
    assert!(LOOK_MS_MAX < CALL_MS_MAX);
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
    Missing,
}

impl Charge {
    pub fn nano_usd(&self) -> Option<u64> {
        match self {
            Self::Answered(nano_usd) => Some(*nano_usd),
            Self::Listed(row) => Some(row.nano_usd),
            Self::Refused | Self::Missing => None,
        }
    }
}

impl Sent {
    pub fn next_look_ms(&self, now: u64) -> u64 {
        assert!(self.charge.is_none());
        let since_ms = now.saturating_sub(self.ended_ms.unwrap_or(self.at_ms));
        now.saturating_add(since_ms.clamp(LOOK_MS, LOOK_MS_MAX))
    }

    pub fn reconcile(&self, rows: &[Listed], near: &[Self], now: u64) -> Option<Charge> {
        assert!(self.charge.is_none());
        assert!(near.iter().all(|sent| sent.id != self.id));
        assert!(near.iter().all(|sent| sent.model == self.model));
        let mut left: Vec<_> = rows.iter().collect();
        for sent in near.iter().filter(|sent| sent.charge.is_some()) {
            let paid = left.iter().enumerate();
            let paid = paid.filter_map(|(place, row)| Some((sent.paid_off_ms(row)?, place)));
            if let Some((_, place)) = paid.min() {
                left.swap_remove(place);
            }
        }
        let own = left.into_iter();
        let own = own.filter_map(|row| Some((self.off_ms(row, now)?, row)));
        let Some((off_ms, row)) = own.min_by_key(|(off_ms, _)| *off_ms) else {
            return (now >= self.closes_ms).then_some(Charge::Missing);
        };
        let mut open = near.iter().filter(|sent| sent.charge.is_none());
        let is_new = now < row.end_ms.saturating_add(SURE_MS);
        let is_contested = open.any(|sent| {
            let other = sent.off_ms(row, now);
            other.is_some_and(|other| match sent.ended_ms {
                None => is_new,
                Some(_) => (other, sent.id) < (off_ms, self.id),
            })
        });
        (!is_contested).then(|| Charge::Listed(row.clone()))
    }

    fn off_ms(&self, row: &Listed, now: u64) -> Option<u64> {
        let earliest_ms = self.at_ms.saturating_sub(EARLY_MS);
        let latest_ms = self.at_ms.saturating_add(LATE_MS);
        assert!(earliest_ms < latest_ms);
        let end_off_ms = self.ended_ms.map_or(0, |end| end.abs_diff(row.end_ms));
        let off_ms = self.at_ms.abs_diff(row.start_ms) + end_off_ms;
        let is_open = self.ended_ms.is_none() || now >= self.closes_ms;
        let is_near =
            (earliest_ms..=latest_ms).contains(&row.start_ms) && (off_ms <= LISTED_MS || is_open);
        is_near.then_some(off_ms)
    }

    fn paid_off_ms(&self, row: &Listed) -> Option<u64> {
        match self.charge.as_ref()? {
            Charge::Listed(own) => (own.id == row.id).then_some(0),
            paid if paid.nano_usd() == Some(row.nano_usd) => self.off_ms(row, self.at_ms),
            _ => None,
        }
    }
}
