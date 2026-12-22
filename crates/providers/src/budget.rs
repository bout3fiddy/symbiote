use crate::boat::RUN_SECS;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use symbiote_core::pace::{Account, DAY_MS, HUNT_USD, Month, USD_DAY, USD_HOUR};
use symbiote_engine::{atomic, now_ms, process, storage_home};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const LEDGER: &str = "pace.json";
const LEDGER_BYTES: u64 = 4096;
const LIMITS_BYTES: usize = 64 * 1024;
const LIMITS_TIMEOUT_SECS: u64 = 15;
const RUNS_PER_ROUND: u64 = 3;

#[derive(Deserialize)]
struct Window {
    remaining: u64,
}

#[derive(Deserialize)]
struct Starts {
    minute: Window,
    hour: Window,
    day: Window,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Included {
    vm_hours: f64,
    vm_hours_remaining: f64,
    period_end: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    subscription_status: String,
    next_start_dollars: f64,
    start_blocked_reason: Value,
    plan_included: Included,
    subscription_remaining_seconds: u64,
    starts: Starts,
}

impl Limits {
    fn read() -> Result<Self> {
        let data = process::run(
            Command::new("boat").args(["limits", "--json"]),
            vec![],
            LIMITS_BYTES,
            LIMITS_TIMEOUT_SECS,
        )
        .context("Boat limits unavailable, check Boat login")?;
        serde_json::from_slice(&data).context("incomplete Boat limits")
    }

    fn month(&self, now: u64) -> Result<Month> {
        let plan = &self.plan_included;
        let end =
            OffsetDateTime::parse(&plan.period_end, &Rfc3339)?.to_offset(time::UtcOffset::UTC);
        let end_ms = u64::try_from(end.unix_timestamp_nanos() / 1_000_000)?;
        let previous = end.month().previous();
        let year = end.year() - i32::from(end.month() == time::Month::January);
        let span = u64::from(previous.length(year)) * DAY_MS;
        let start_ms = end_ms.checked_sub(span).context("invalid Boat period")?;
        ensure!((start_ms..end_ms).contains(&now), "Boat period out of date");
        ensure!(
            plan.vm_hours > 0.0 && (0.0..=plan.vm_hours).contains(&plan.vm_hours_remaining),
            "invalid Boat hours"
        );
        Ok(Month {
            hours: plan.vm_hours,
            left: plan.vm_hours_remaining,
            start_ms,
            end_ms,
        })
    }

    fn blocked(&self, month: Month, runs: u64) -> Option<&'static str> {
        let starts = &self.starts;
        if self.subscription_status != "active" {
            Some("inactive subscription")
        } else if self.next_start_dollars != 0.0 {
            Some("paid start")
        } else if !self.start_blocked_reason.is_null() {
            Some("start blocked")
        } else if starts.minute.remaining == 0
            || starts.hour.remaining < runs
            || starts.day.remaining < runs
        {
            Some("insufficient included starts")
        } else if self.short_hours(month, runs) {
            Some("insufficient included hours")
        } else {
            None
        }
    }

    fn short_hours(&self, month: Month, runs: u64) -> bool {
        self.subscription_remaining_seconds < RUN_SECS * runs
            || month.left * 3600.0 < (RUN_SECS * runs) as f64
    }

    fn wait_ms(&self, account: Account, month: Month, now: u64) -> u64 {
        let mut wait = account.hunt_wait_ms(now);
        if self.short_hours(month, RUNS_PER_ROUND) {
            wait = wait.max(month.end_ms.saturating_sub(now));
        }
        wait
    }
}

pub(crate) fn check_start() -> Result<()> {
    let limits = Limits::read()?;
    let month = limits.month(now_ms()?)?;
    if let Some(reason) = limits.blocked(month, 1) {
        return Err(symbiote_engine::BudgetStop(reason).into());
    }
    Ok(())
}

fn read(home: &Path, now: u64) -> Result<Account> {
    let mut account = match File::open(home.join(LEDGER)) {
        Ok(file) => {
            ensure!(file.metadata()?.len() <= LEDGER_BYTES, "oversized budget");
            serde_json::from_reader::<_, Account>(file.take(LEDGER_BYTES))
                .context("invalid budget")?
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Account::new(now),
        Err(e) => return Err(e.into()),
    };
    ensure!(account.valid(), "invalid budget state");
    account.advance(now);
    Ok(account)
}

pub struct Pace {
    _lock: File,
    home: PathBuf,
    account: Account,
    month: Month,
    parallel_starts: usize,
    pub wait_ms: u64,
}

impl Pace {
    pub fn acquire() -> Result<Self> {
        let home = storage_home()?;
        fs::create_dir_all(&home)?;
        let lock = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(home.join("pace.lock"))?;
        lock.try_lock()
            .context("another round owns the provider budget")?;
        let limits = Limits::read()?;
        let now = now_ms()?;
        let month = limits.month(now)?;
        let account = read(&home, now)?;
        let wait_ms = limits.wait_ms(account, month, now);
        if wait_ms == 0
            && let Some(reason) = limits.blocked(month, RUNS_PER_ROUND)
        {
            anyhow::bail!("Boat budget blocked new work ({reason})");
        }
        Ok(Self {
            _lock: lock,
            home,
            account,
            month,
            parallel_starts: limits
                .starts
                .minute
                .remaining
                .min(limits.starts.hour.remaining / RUNS_PER_ROUND)
                .min(limits.starts.day.remaining / RUNS_PER_ROUND)
                .min(limits.subscription_remaining_seconds / (RUN_SECS * RUNS_PER_ROUND))
                .min((month.left * 3600.0) as u64 / (RUN_SECS * RUNS_PER_ROUND))
                as usize,
            wait_ms,
        })
    }

    pub fn resting(&self) -> bool {
        self.account.resting
    }
    pub fn sim_buffer_ready(&self) -> bool {
        !self.account.resting || self.account.jar.left_usd + 0.40 < self.account.jar.cap_usd * 0.8
    }
    pub fn spare(&self, now: u64) -> bool {
        self.month.spare(now) > RUN_SECS as f64 / 3600.0 && self.account.boat_resume_ms <= now
    }

    pub fn width(&self) -> usize {
        const WORKSPACES: usize = 10;
        self.account
            .width()
            .min(WORKSPACES)
            .min(self.parallel_starts)
    }

    pub fn account_snapshot(&self) -> Account {
        self.account
    }

    pub fn live_width(&self, baseline: &mut Account, allow_ramp: bool) -> Result<(usize, bool)> {
        const WORKSPACES: usize = 10;
        self.change(|account, now| {
            if account.today.concurrency_refusals != baseline.today.concurrency_refusals
                || (allow_ramp && account.ramp_progress(*baseline, now))
            {
                *baseline = *account;
            }
            let width = account.width().min(WORKSPACES).min(self.parallel_starts);
            Ok((width, account.resting))
        })
    }

    pub(crate) fn change<T>(
        &self,
        action: impl FnOnce(&mut Account, u64) -> Result<T>,
    ) -> Result<T> {
        let guard = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.home.join("reservations.lock"))?;
        guard.lock()?;
        let now = now_ms()?;
        let mut current = read(&self.home, now)?;
        let result = action(&mut current, now)?;
        ensure!(current.valid(), "invalid budget state");
        let data = serde_json::to_vec(&current)?;
        ensure!(data.len() as u64 <= LEDGER_BYTES, "oversized budget");
        atomic(&self.home, LEDGER, &data)?;
        Ok(result)
    }
    pub fn finish(&self) -> Result<()> {
        let current = Limits::read()
            .and_then(|v| v.month(now_ms()?))
            .unwrap_or(self.month);
        self.change(|account, now| {
            account.ramp(self.account, now);
            if account.resting || current.left <= 0.0 {
                account.finish(current, now);
            } else if current.left < self.month.left {
                let elapsed = now.saturating_sub(self.account.jar.at_ms);
                let used_ms = ((self.month.left - current.left) * 3_600_000.0).ceil() as u64;
                let paced = current.nap_ms(now, used_ms.max(1)).unwrap_or_default();
                account.boat_resume_ms = now.saturating_add(paced.saturating_sub(elapsed));
            }
            Ok(())
        })
    }
}

pub fn status() -> Result<Value> {
    let limits = Limits::read()?;
    let now = now_ms()?;
    let month = limits.month(now)?;
    let account = read(&storage_home()?, now)?;
    let blocked = limits.blocked(month, RUNS_PER_ROUND);
    let wait = limits.wait_ms(account, month, now);
    Ok(json!({
        "provider_budget_ready":blocked.is_none() && wait == 0,
        "wait_ms": wait,
        "boundless":{
            "flights":account.flights,"admissible":account.width(),"source":"local_rate_card","estimated_left_usd":account.jar.left_usd,"cap_usd":account.jar.cap_usd,
            "refill_usd_per_hour":USD_HOUR,"daily_limit_usd":USD_DAY,
            "full_in_ms":account.jar.refill_ms(1.0),"hunt_usd":HUNT_USD,
            "resting":account.resting,"retry_in_ms":account.retry_ms.saturating_sub(now),
            "last_refusal":account.last_refusal,"today_utc":account.today,
            "reserved_usd":account.today.reserved_usd()
        },
        "boat":{
            "period_end":limits.plan_included.period_end,"hours":month.hours,"left_hours":month.left,
            "spare_hours":month.spare(now),"blocked":blocked,
            "resume_in_ms":account.boat_resume_ms.saturating_sub(now),
            "next_start_usd":limits.next_start_dollars,
            "starts_left":{"minute":limits.starts.minute.remaining,"hour":limits.starts.hour.remaining,
                "day":limits.starts.day.remaining}
        }
    }))
}
