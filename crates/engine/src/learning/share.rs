use crate::{Repo, Search, Trace, journal::WINDOW_MAX};
use anyhow::Result;
use symbiote_core::{
    Action,
    share::{Earnings, Look, Share},
};

pub struct Grant {
    pub start: Search,
    pub share: Share,
    pub prior: (&'static str, [u8; 2]),
}

impl Trace {
    pub(crate) fn account(&self, total: u64) -> Look {
        assert!(self.run.id > 0);
        let steps = self.stages.iter().chain(&self.prior_attempts);
        let hunts = steps.filter(|step| step.action == Action::Hunt);
        let mut bills = Vec::new();
        for hunt in hunts {
            for bill in hunt.meter.bills() {
                if let Some(cost) = bill.estimated_nano_usd {
                    bills.push((bill.started_ms.unwrap_or(hunt.started_ms), cost));
                }
            }
        }
        Look {
            total,
            bills,
            confirmed: self.confirmed(),
        }
    }
}

impl Repo {
    pub fn portion(
        &self,
        grant: &Grant,
        now: u64,
        spending: &dyn Fn(u64) -> Result<u64>,
    ) -> Result<Earnings> {
        assert!(now > 0);
        let source = serde_json::to_string(&grant.start)?;
        let params = (source, WINDOW_MAX);
        let saved = self.read::<(u64, Option<Look>)>(include_str!("share.sql"), params)?;
        assert!(saved.len() as u64 <= WINDOW_MAX);
        let mut looks = Vec::with_capacity(saved.len());
        for (id, account) in saved.into_iter().rev() {
            if let Some(look) = account {
                looks.push(look);
            } else if let Some(run) = self.trace(id)? {
                looks.push(run.account(spending(run.started_ms)?));
            }
        }
        let earned = grant.share.earned(now, spending(now)?, looks);
        assert!(earned.limit <= earned.total);
        Ok(earned)
    }
}
