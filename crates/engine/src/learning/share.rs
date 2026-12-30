use crate::{Repo, Search, Trace, journal::WINDOW_MAX};
use anyhow::Result;
use symbiote_core::{
    Action, Feedback,
    share::{Earnings, Look, Share},
};

pub struct Grant {
    pub start: Search,
    pub share: Share,
    pub prior: (&'static str, [u8; 2]),
}

impl Trace {
    pub(crate) fn account(&self, total: u64) -> Look {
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
        let proved = self
            .stages
            .iter()
            .any(|s| s.action == Action::Prove && s.result == "reproduced");
        let judge = self
            .stages
            .iter()
            .find(|s| s.action == Action::Judge && s.result == "approved");
        let valid =
            proved && self.run.bug.is_some() && self.feedback != Some(Feedback::FalsePositive);
        let confirmed = judge.filter(|_| valid).and_then(|s| {
            Some((
                s.started_ms.saturating_add(s.duration_ms?),
                s.meter.severity?,
            ))
        });
        assert!(confirmed.is_none() || proved);
        assert!(confirmed.is_none() || self.run.bug.is_some());
        Look {
            total,
            bills,
            confirmed,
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
