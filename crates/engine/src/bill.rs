use crate::database::{Saving, rows};
use crate::{Meter, Repo, Trace, acceptance, journal};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;
use symbiote_core::request::Charge;

const PROOF: &str = "SELECT proof -> '$.candidate' FROM run
    WHERE id = ?1 AND proof -> '$.candidate' IS NOT NULL";
const HELD: &str = "SELECT json_quote(value) FROM (
        SELECT record FROM next WHERE run = ?1
        UNION ALL SELECT * FROM (
            SELECT body FROM line WHERE run = ?1 AND kind IN ('proof', 'fix') AND state <> 'done'
            ORDER BY id DESC LIMIT 1
        )
    ) AS step, json_tree(step.record)
    WHERE key = 'request' AND type = 'integer'";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bill {
    pub id: u64,
    pub run: u64,
    pub attempt: u64,
    pub model: String,
    pub at_ms: u64,
    pub ended_ms: u64,
    pub charge: Charge,
}

impl Bill {
    fn call(&self) -> Meter {
        assert!(self.id > 0);
        assert!(!self.model.is_empty());
        Meter {
            started_ms: Some(self.at_ms),
            duration_ms: Some(self.ended_ms.saturating_sub(self.at_ms)),
            request: Some(self.id),
            model: Some(self.model.clone()),
            estimated_nano_usd: Some(self.charge.booked_nano_usd()),
            reason: Some("interrupted".into()),
            ..Meter::default()
        }
    }
}

impl Trace {
    fn enter(&mut self, bill: &Bill) -> Result<Option<bool>> {
        assert_eq!(self.run.id, bill.run);
        let mut own = None;
        for stage in self.stages.iter_mut().chain(&mut self.prior_attempts) {
            let mut calls = stage.meter.calls.iter_mut();
            if let Some(call) = calls.find(|call| call.request == Some(bill.id)) {
                let is_new = call.estimated_nano_usd.is_none();
                let booked = bill.charge.booked_nano_usd();
                call.estimated_nano_usd.get_or_insert(booked);
                return Ok(Some(is_new));
            }
            if stage.started_ms == bill.attempt {
                own = Some(stage);
            }
        }
        let own = own.with_context(|| format!("charge {} has no attempt", bill.id))?;
        assert_eq!(own.started_ms, bill.attempt);
        if own.duration_ms.is_none() {
            return Ok(None);
        }
        own.meter.calls.push(bill.call());
        Ok(Some(true))
    }

    fn reseal(&self, db: &Saving<'_>) -> Result<Option<String>> {
        let Some(seal) = &self.seal else {
            return Ok(None);
        };
        assert!(!seal.is_empty());
        let candidate = rows::<Value>(db, PROOF, [self.run.id])?.pop();
        let candidate = candidate.context("missing candidate")?;
        assert!(candidate.is_object());
        acceptance::seal(&self.run, &candidate, self).map(Some)
    }
}

impl Repo {
    pub fn enter(&self, run: u64, bills: &[Bill]) -> Result<Vec<u64>> {
        assert!(bills.iter().all(|bill| bill.run == run));
        assert!(bills.is_sorted_by_key(|bill| bill.id));
        self.change(|db| {
            let mut trace = journal::trace(db, run)?.context("unknown run")?;
            let held: Vec<u64> = rows(db, HELD, [run])?;
            let is_sound = trace.reseal(db).is_ok_and(|seal| seal == trace.seal);
            let (mut entered, mut is_changed) = (vec![], false);
            for bill in bills.iter().filter(|bill| !held.contains(&bill.id)) {
                match trace.enter(bill) {
                    Ok(Some(is_new)) => {
                        entered.push(bill.id);
                        is_changed |= is_new;
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("Run {run}: {error:#}"),
                }
            }
            if is_changed {
                if is_sound {
                    trace.seal = trace.reseal(db)?;
                }
                journal::save(db, &trace)?;
            }
            assert!(entered.len() <= bills.len());
            Ok(entered)
        })
    }
}
