use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use symbiote_core::pace::DAY_MS;
use symbiote_core::schedule::{Pool, SHADOW_RESERVE_MS, shadow_budget_allows};

const BUDGET_BYTES_MAX: usize = 512 * 1024;
const DEBITS_MAX: usize = 8192;
const DIGEST_CHARS: usize = 12;

const _: () = {
    assert!(BUDGET_BYTES_MAX > 0);
    assert!(DEBITS_MAX > 0);
    assert!(DIGEST_CHARS == 12);
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowReservation {
    pub run: u64,
    pub verify_ms: u64,
    pub seat: usize,
    pub started_ms: u64,
    pub reserve_ms: u64,
    pub copy_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowDebit {
    pub ended_ms: u64,
    pub busy_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowBudget {
    pub last_now_ms: u64,
    pub active: Option<ShadowReservation>,
    pub debits: Vec<ShadowDebit>,
}

pub fn budget_file_name(project: &str) -> String {
    assert!(!project.is_empty());
    let mut hash = format!("{:x}", Sha256::digest(project.as_bytes()));
    hash.truncate(DIGEST_CHARS);
    assert_eq!(hash.len(), DIGEST_CHARS);
    format!("check-shadow-budget-{hash}.lock")
}

pub fn budget_path(check_home: &Path, project: &str) -> PathBuf {
    assert!(check_home.is_absolute());
    assert!(!project.is_empty());
    check_home.join(budget_file_name(project))
}

pub fn load_budget(check_home: &Path, project: &str) -> Result<ShadowBudget> {
    assert!(check_home.is_absolute());
    assert!(!project.is_empty());
    let path = budget_path(check_home, project);
    let bytes = match crate::bounded(&path, BUDGET_BYTES_MAX) {
        Ok(bytes) => bytes,
        Err(error) => {
            let not_found = error
                .chain()
                .find_map(|cause| cause.downcast_ref::<std::io::Error>())
                .is_some_and(|io| io.kind() == ErrorKind::NotFound);
            if not_found {
                return Ok(ShadowBudget::default());
            }
            return Err(error);
        }
    };
    ensure!(!bytes.is_empty(), "empty shadow budget");
    let budget: ShadowBudget = serde_json::from_slice(&bytes).context("corrupt shadow budget")?;
    ensure!(budget.debits.len() <= DEBITS_MAX, "too many shadow debits");
    Ok(budget)
}

pub fn has_active_reservation(check_home: &Path, project: &str) -> Result<bool> {
    assert!(check_home.is_absolute());
    assert!(!project.is_empty());
    let active = load_budget(check_home, project)?.active.is_some();
    assert!(!active || budget_path(check_home, project).is_file());
    Ok(active)
}

pub fn save_budget(check_home: &Path, project: &str, budget: &ShadowBudget) -> Result<()> {
    assert!(check_home.is_absolute());
    assert!(!project.is_empty());
    ensure!(budget.debits.len() <= DEBITS_MAX, "too many shadow debits");
    let bytes = serde_json::to_vec(budget)?;
    ensure!(bytes.len() <= BUDGET_BYTES_MAX, "shadow budget too large");
    crate::atomic(check_home, &budget_file_name(project), &bytes)
}

pub fn check_window_ms(db: &Connection, now_ms: u64) -> Result<u64> {
    assert!(now_ms > 0);
    let since = now_ms.saturating_sub(DAY_MS);
    assert!(since <= now_ms);
    let sql = "SELECT coalesce(sum(busy_ms), 0) FROM spell
               WHERE pool = ?1 AND ended_ms > ?2 AND ended_ms <= ?3";
    let total: i64 = db.query_row(sql, (Pool::Checks as u8, since, now_ms), |row| row.get(0))?;
    ensure!(total >= 0, "negative check window");
    Ok(total as u64)
}

impl ShadowBudget {
    pub fn clock_regressed(&self, now_ms: u64) -> bool {
        assert!(now_ms > 0);
        let regressed = now_ms < self.last_now_ms;
        assert!(!regressed || self.last_now_ms > 0);
        regressed
    }

    pub fn prune(&mut self, now_ms: u64) {
        assert!(now_ms >= self.last_now_ms);
        let since = now_ms.saturating_sub(DAY_MS);
        self.debits
            .retain(|debit| debit.ended_ms > since && debit.ended_ms <= now_ms);
        assert!(self.debits.len() <= DEBITS_MAX);
    }

    pub fn rolling_ms(&self, now_ms: u64, include_active: bool) -> Option<u64> {
        assert!(now_ms > 0);
        if self.clock_regressed(now_ms) {
            return None;
        }
        let since = now_ms.saturating_sub(DAY_MS);
        let mut total = 0u64;
        for debit in &self.debits {
            if debit.ended_ms > since && debit.ended_ms <= now_ms {
                total = total.checked_add(debit.busy_ms)?;
            }
        }
        if include_active
            && let Some(active) = &self.active
            && active.started_ms > since
            && active.started_ms <= now_ms
        {
            total = total.checked_add(active.reserve_ms)?;
        }
        assert!(total < u64::MAX || !self.debits.is_empty() || self.active.is_some());
        Some(total)
    }

    pub fn reserve(
        &mut self,
        reservation: ShadowReservation,
        now_ms: u64,
        window_ms: u64,
    ) -> Result<bool> {
        assert_eq!(reservation.reserve_ms, SHADOW_RESERVE_MS);
        assert!(reservation.run > 0 && reservation.verify_ms > 0);
        if self.active.is_some() || self.clock_regressed(now_ms) {
            return Ok(false);
        }
        self.prune(now_ms);
        if self.debits.len() >= DEBITS_MAX {
            return Ok(false);
        }
        let Some(rolling) = self.rolling_ms(now_ms, false) else {
            return Ok(false);
        };
        if !shadow_budget_allows(rolling, reservation.reserve_ms, window_ms) {
            return Ok(false);
        }
        self.last_now_ms = now_ms;
        self.active = Some(reservation);
        Ok(true)
    }

    pub fn settle(&mut self, done_ms: u64, busy_ms: u64) -> Result<()> {
        assert!(self.active.is_some());
        assert!(done_ms > 0);
        let settled_ms = done_ms.max(self.last_now_ms);
        self.prune(settled_ms);
        self.active = None;
        self.last_now_ms = settled_ms;
        if self.debits.len() >= DEBITS_MAX {
            self.debits.remove(0);
        }
        self.debits.push(ShadowDebit {
            ended_ms: settled_ms,
            busy_ms,
        });
        assert!(self.active.is_none());
        Ok(())
    }

    pub fn reconcile_interrupted(&mut self, now_ms: u64) -> Option<ShadowReservation> {
        let active = self.active.take()?;
        assert!(active.reserve_ms > 0);
        let ended_ms = now_ms.max(self.last_now_ms).max(active.started_ms);
        self.prune(ended_ms);
        self.last_now_ms = ended_ms;
        if self.debits.len() >= DEBITS_MAX {
            self.debits.remove(0);
        }
        self.debits.push(ShadowDebit {
            ended_ms,
            busy_ms: active.reserve_ms,
        });
        assert!(self.active.is_none());
        Some(active)
    }
}
