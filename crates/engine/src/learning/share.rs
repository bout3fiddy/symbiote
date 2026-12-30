use crate::{Repo, Search, journal::WINDOW_MAX};
use anyhow::Result;
use symbiote_core::{
    Severity,
    share::{Earnings, PERIOD_MS, Share},
};

pub struct Grant {
    pub start: Search,
    pub share: Share,
    pub prior: (&'static str, [u8; 2]),
}

impl Repo {
    pub fn portion(&self, grant: &Grant, now: u64) -> Result<Earnings> {
        let since = now.saturating_sub(PERIOD_MS);
        let source = serde_json::to_string(&grant.start)?;
        let reward = serde_json::to_string(&grant.share.reward)?;
        let params = (source, WINDOW_MAX, since, now, PERIOD_MS - 1, reward);
        let rows =
            self.read::<(u64, u64, u64, Option<Severity>)>(include_str!("share.sql"), params)?;
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|(total, used, ..)| used <= total));
        Ok(grant.share.earned(rows))
    }
}
