use crate::{Repo, Search, journal::WINDOW_MAX};
use anyhow::{Result, ensure};
use symbiote_core::{
    pace::DAY_MS,
    share::{CAP, Earnings, RESERVE, Spent, admits, earned},
};

pub type Ledger<'a> = dyn Fn(u64, &[u64]) -> Result<[Spent; 2]> + 'a;

pub struct Grant {
    pub start: Search,
    pub tier: fn(&str) -> u8,
}

impl Repo {
    pub fn portion(&self, grant: &Grant, now: u64, spending: &Ledger<'_>) -> Result<Earnings> {
        assert!(now > 0);
        let source = serde_json::to_string(&grant.start)?;
        assert!(source.starts_with('"'));
        let params = (source, now.saturating_sub(DAY_MS), WINDOW_MAX + 1);
        let saved = self.read::<(u64, u64)>(include_str!("share.sql"), params)?;
        ensure!(
            saved.len() as u64 <= WINDOW_MAX,
            "too many searches in a day"
        );
        let last = saved.iter().map(|&(_, at)| at).max().unwrap_or_default();
        let runs: Vec<_> = saved.into_iter().map(|(id, _)| id).collect();
        let spent = spending(now, &runs)?;
        assert!(spent[0].own <= spent[1].own && spent[0].total <= spent[1].total);
        if !admits(spent[0], spent[1], CAP, RESERVE) {
            return Ok(Earnings {
                hours: spent[0],
                day: spent[1],
                ..Earnings::default()
            });
        }
        let db = self.moment("HEAD")?;
        let returned = self.returned_in(&db)?;
        let results = super::searches(&db, None, &returned)?;
        assert!(results.cohort.len() as u64 <= WINDOW_MAX);
        Ok(earned(&results.cohort, spent, now.saturating_sub(last)))
    }
}
