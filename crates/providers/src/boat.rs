use crate::sandbox::{Availability, Capacity, Monthly, OUTPUT_BYTES_MAX, Sandbox, Unavailable};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use symbiote_core::pace::{DAY_MS, Month};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_engine::{RUNNER, now_ms, process};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const LOGIN_SECS_MAX: u64 = 600;
const LOGIN_POLL_MS: u64 = 200;
const TIMEOUT_SECS: u64 = 1200;
const STARTUP_SECS: u64 = 180;
const RUN_SECS: u64 = TIMEOUT_SECS + STARTUP_SECS;
const LIMITS_BYTES: usize = 64 * 1024;
const LIMITS_TIMEOUT_SECS: u64 = 15;
const RUNS_PER_ROUND: u64 = 3;
const ROUND_SECS: u64 = RUN_SECS * RUNS_PER_ROUND;
const _: () = {
    assert!(ROUND_SECS > RUN_SECS);
    assert!(RUN_SECS > LIMITS_TIMEOUT_SECS);
    assert!(WORKERS_MAX as u64 <= u64::MAX / ROUND_SECS);
    assert!(RUN_SECS > TIMEOUT_SECS);
    assert!(STARTUP_SECS < TIMEOUT_SECS);
    assert!(LOGIN_POLL_MS > 0);
    assert!(LOGIN_POLL_MS < LOGIN_SECS_MAX * 1000);
};

const UNAVAILABLE: Unavailable = Unavailable("boat_unavailable");

pub struct Boat;

impl Sandbox for Boat {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        check_start().context(UNAVAILABLE)?;
        assert!(Path::new(RUNNER).is_relative());
        assert_eq!(Path::new(RUNNER).components().count(), 1);
        let output = process::run(
            Command::new("boat")
                .args([
                    "run",
                    "--no-env",
                    "--no-update",
                    "--type",
                    "default",
                    "--push",
                ])
                .arg(root)
                .args([
                    "--timeout",
                    &TIMEOUT_SECS.to_string(),
                    "--",
                    "python3",
                    "-I",
                    RUNNER,
                ]),
            vec![],
            OUTPUT_BYTES_MAX,
            RUN_SECS,
        )
        .context(UNAVAILABLE)?;
        assert!(output.len() <= OUTPUT_BYTES_MAX);
        Ok(output)
    }
}

impl Boat {
    pub fn login() -> Result<()> {
        Self::authenticate().context(UNAVAILABLE)
    }

    fn authenticate() -> Result<()> {
        use std::time::{Duration, Instant};
        let deadline = Instant::now() + Duration::from_secs(LOGIN_SECS_MAX);
        let mut child = process::guarded(Command::new("boat").arg("login"))
            .spawn()
            .context("install the Boat CLI")?;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Boat login failed");
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                child.kill()?;
                child.wait()?;
                anyhow::bail!("Boat login timed out");
            }
            let pause = remaining.min(Duration::from_millis(LOGIN_POLL_MS));
            assert!(!pause.is_zero());
            assert!(pause <= remaining);
            std::thread::sleep(pause);
        }
    }
}

impl Capacity for Boat {
    fn name(&self) -> &'static str {
        "boat"
    }

    fn unavailable(&self) -> Unavailable {
        UNAVAILABLE
    }

    fn available(&self) -> Result<Availability> {
        let limits = Limits::read()?;
        let now = now_ms()?;
        let month = limits.month(now)?;
        let blocked = limits.blocked(month, RUNS_PER_ROUND);
        let retry_at_ms = if limits.short_hours(month, RUNS_PER_ROUND) {
            month.end_ms
        } else {
            0
        };
        let parallel_starts = limits.parallel_starts(month)?;
        if blocked.is_none() {
            assert!(parallel_starts > 0);
            assert_eq!(retry_at_ms, 0);
            assert_eq!(limits.next_start_dollars, 0.0);
        }
        Ok(Availability {
            parallel_starts,
            blocked,
            retry_at_ms,
            monthly: Some(Monthly {
                period: month,
                run_secs: RUN_SECS,
            }),
            details: json!({
                "period_end":limits.plan_included.period_end,
                "hours":month.hours,"left_hours":month.left,
                "spare_hours":month.spare(now),
                "next_start_usd":limits.next_start_dollars,
                "starts_left":{"minute":limits.starts.minute.remaining,
                    "hour":limits.starts.hour.remaining,
                    "day":limits.starts.day.remaining}
            }),
        })
    }
}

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
        assert!(data.len() <= LIMITS_BYTES);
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
        assert!((28 * DAY_MS..=31 * DAY_MS).contains(&span));
        let start_ms = end_ms.checked_sub(span).context("invalid Boat period")?;
        assert!(start_ms < end_ms);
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
        assert!((1..=RUNS_PER_ROUND).contains(&runs));
        assert_eq!(self.plan_included.vm_hours_remaining, month.left);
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
        assert!(month.left <= month.hours);
        assert!(RUN_SECS * runs <= ROUND_SECS);
        self.subscription_remaining_seconds < RUN_SECS * runs
            || month.left * 3600.0 < (RUN_SECS * runs) as f64
    }

    fn parallel_starts(&self, month: Month) -> Result<usize> {
        let starts = self
            .starts
            .minute
            .remaining
            .min(self.starts.hour.remaining / RUNS_PER_ROUND)
            .min(self.starts.day.remaining / RUNS_PER_ROUND)
            .min(self.subscription_remaining_seconds / ROUND_SECS)
            .min((month.left * 3600.0) as u64 / ROUND_SECS)
            .min(WORKERS_MAX as u64);
        let runs = starts * RUNS_PER_ROUND;
        assert!(runs <= self.starts.hour.remaining);
        assert!(runs <= self.starts.day.remaining);
        assert!(starts <= self.starts.minute.remaining);
        assert!(runs * RUN_SECS <= self.subscription_remaining_seconds);
        assert!((runs * RUN_SECS) as f64 <= month.left * 3600.0);
        Ok(usize::try_from(starts)?)
    }
}

fn check_start() -> Result<()> {
    let limits = Limits::read()?;
    let month = limits.month(now_ms()?)?;
    if let Some(reason) = limits.blocked(month, 1) {
        return Err(symbiote_engine::BudgetStop(reason).into());
    }
    assert_eq!(limits.next_start_dollars, 0.0);
    assert!(limits.start_blocked_reason.is_null());
    assert!(limits.starts.minute.remaining > 0);
    Ok(())
}
