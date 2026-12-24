mod ledger;

use crate::model::Usage;
use crate::sandbox::{Availability, Capacity};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use symbiote_core::pace::{Account, HUNT_USD, OPEN_MAX, RUN_USD, Sent, USD_DAY, USD_HOUR};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_engine::{BudgetStop, now_ms, storage_home};

const RESERVATION_TIMEOUT_MS: u64 = 10_000;
const RESERVATION_POLL_MS: u64 = 5;
const SIMULATION_BUFFER_USD: f64 = 0.40;
const _: () = {
    assert!(RUN_USD * WORKERS_MAX as f64 <= USD_DAY);
    assert!(RESERVATION_POLL_MS > 0);
    assert!(RESERVATION_POLL_MS < RESERVATION_TIMEOUT_MS);
    assert!(SIMULATION_BUFFER_USD >= HUNT_USD);
    assert!(SIMULATION_BUFFER_USD < RUN_USD);
};

struct SandboxBudget {
    source: Box<dyn Capacity>,
    report: Availability,
}

pub struct Pace {
    home: PathBuf,
    account: Account,
    sandbox: Option<SandboxBudget>,
    pub wait_ms: u64,
}

impl Pace {
    pub fn acquire(capacity: impl Capacity + 'static) -> Result<Self> {
        Self::acquire_in(&storage_home()?, Some(Box::new(capacity)))
    }

    pub fn inference() -> Result<Self> {
        Self::acquire_in(&storage_home()?, None)
    }

    pub fn acquire_in(home: &Path, capacity: Option<Box<dyn Capacity>>) -> Result<Self> {
        fs::create_dir_all(home)?;
        let sandbox = if let Some(source) = capacity {
            let report = Availability::observe(source.as_ref())?;
            Some(SandboxBudget { source, report })
        } else {
            None
        };
        let now = now_ms()?;
        let (account, _) = ledger::read(home, now)?;
        let wait_ms = if let Some(budget) = &sandbox {
            let wait = budget.report.wait_ms(account, now);
            if wait == 0 {
                if let Some(reason) = budget.report.blocked {
                    return Err(
                        anyhow::anyhow!("sandbox budget blocked new work ({reason})")
                            .context(budget.source.unavailable()),
                    );
                }
                if budget.report.parallel_starts == 0 {
                    return Err(
                        anyhow::anyhow!("no sandbox capacity").context(budget.source.unavailable())
                    );
                }
                assert!(account.sandbox_resume_ms <= now);
                assert!(budget.report.retry_at_ms <= now);
            }
            wait
        } else {
            account.inference_wait_ms(now)
        };
        if wait_ms == 0 {
            assert_eq!(account.call_wait_ms(now), 0);
            assert!(!account.resting);
            assert!(account.width() > 0);
        }
        Ok(Self {
            home: home.to_owned(),
            account,
            sandbox,
            wait_ms,
        })
    }

    pub fn resting(&self) -> bool {
        if self.account.resting {
            assert_eq!(self.account.width(), 0);
        }
        self.account.resting
    }

    pub fn sim_buffer_ready(&self) -> bool {
        !self.account.resting || self.account.jar.left_usd + SIMULATION_BUFFER_USD < RUN_USD
    }

    pub fn spare(&self, now: u64) -> bool {
        let Some(budget) = &self.sandbox else {
            return false;
        };
        let report = &budget.report;
        if self.account.sandbox_resume_ms > now
            || report.retry_at_ms > now
            || report.blocked.is_some()
            || report.parallel_starts == 0
        {
            return false;
        }
        assert!(report.parallel_starts <= WORKERS_MAX);
        assert!(self.account.sandbox_resume_ms <= now);
        report.monthly.is_none_or(|month| {
            (month.period.start_ms..month.period.end_ms).contains(&now)
                && month.period.spare(now) > month.run_secs as f64 / 3600.0
        })
    }

    pub fn width(&self) -> usize {
        self.bounded_width(self.account)
    }

    fn bounded_width(&self, account: Account) -> usize {
        let Some(budget) = &self.sandbox else {
            return 0;
        };
        if self.wait_ms > 0 {
            return 0;
        }
        assert!(budget.report.blocked.is_none());
        assert!(budget.report.parallel_starts <= WORKERS_MAX);
        let width = account.width().min(budget.report.parallel_starts);
        assert!(width <= account.flights as usize);
        if width > 0 {
            assert!(!account.resting);
            assert!(width as f64 * RUN_USD <= account.jar.left_usd);
        }
        width
    }

    pub fn account_snapshot(&self) -> Account {
        self.account
    }

    pub fn live_width(&self, baseline: &mut Account, allow_ramp: bool) -> Result<usize> {
        self.change(|account, _, now| {
            if account.today.concurrency_refusals != baseline.today.concurrency_refusals
                || (allow_ramp && account.ramp_progress(*baseline, now))
            {
                *baseline = *account;
            }
            assert_eq!(
                baseline.today.concurrency_refusals,
                account.today.concurrency_refusals
            );
            let width = self.bounded_width(*account);
            assert!(width <= WORKERS_MAX);
            if self.sandbox.is_none() {
                assert_eq!(width, 0);
            }
            Ok(width)
        })
    }

    pub(crate) fn change<T>(
        &self,
        action: impl FnOnce(&mut Account, &mut Vec<Sent>, u64) -> Result<T>,
    ) -> Result<T> {
        let guard = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.home.join("reservations.lock"))?;
        let deadline = Instant::now() + Duration::from_millis(RESERVATION_TIMEOUT_MS);
        loop {
            match guard.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
                Err(std::fs::TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    ensure!(!remaining.is_zero(), "reservation lock timed out");
                    std::thread::sleep(remaining.min(Duration::from_millis(RESERVATION_POLL_MS)));
                }
            }
        }
        let now = now_ms()?;
        let (mut current, mut open) = ledger::read(&self.home, now)?;
        let (previous_ms, known) = (current.jar.at_ms, open.clone());
        let result = action(&mut current, &mut open, now)?;
        assert!(current.jar.at_ms >= previous_ms);
        assert!(current.jar.at_ms >= now);
        assert_eq!(current.today.unconfirmed_calls as usize, open.len());
        if open != known {
            ledger::save_open(&self.home, &open)?;
        }
        ledger::save(&self.home, &current)?;
        Ok(result)
    }

    pub fn send(&self, model: &str) -> Result<Result<Sent, u64>> {
        self.change(|account, open, now| {
            let wait_ms = account.call_wait_ms(now);
            if wait_ms > 0 {
                return Ok(Err(wait_ms));
            }
            let is_full = open.len() >= OPEN_MAX;
            ensure!(!is_full, BudgetStop("too many requests without an answer"));
            assert!(now >= account.retry_ms);
            open.push(account.send(model, now));
            assert!(open.iter().all(|sent| sent.at_ms <= now));
            Ok(open.last().cloned().ok_or(wait_ms))
        })
    }

    pub fn ended(&self, sent: Sent) -> Result<Sent> {
        assert!(sent.ended_ms.is_none());
        self.change(|_, open, now| {
            let mut ended = sent.clone();
            ended.ended_ms = Some(now.max(sent.at_ms));
            let known = open.iter_mut().find(|other| **other == sent);
            known.into_iter().for_each(|other| *other = ended.clone());
            assert!(ended.ended_ms >= Some(sent.at_ms));
            Ok(ended)
        })
    }

    pub fn settle(&self, sent: &Sent, charge: Option<f64>) -> Result<()> {
        assert!(charge.is_none_or(|usd| usd >= 0.0));
        self.change(|account, open, now| {
            let known = open.iter().position(|other| other == sent);
            if let Some(place) = known {
                assert_eq!(open.remove(place), *sent);
                account.settle(sent, charge, now);
            }
            Ok(())
        })
    }

    pub fn open(&self) -> Result<Vec<Sent>> {
        ledger::read(&self.home, now_ms()?).map(|(_, open)| open)
    }

    pub fn reconcile(
        &self,
        sent: &Sent,
        look_up: impl FnOnce(&Sent) -> Result<Option<Usage>>,
    ) -> Result<Option<Usage>> {
        let listed = look_up(sent)?;
        let charge = listed.and_then(Usage::usd);
        assert!(charge.is_none() || listed.is_some());
        if charge.is_some() || sent.is_over(now_ms()?) {
            self.settle(sent, charge)?;
        }
        Ok(listed)
    }

    pub fn finish(&self) -> Result<()> {
        let periods = if let Some(budget) = &self.sandbox
            && let Some(before) = budget.report.monthly
        {
            let current = match Availability::observe(budget.source.as_ref()) {
                Ok(report) => report.monthly.unwrap_or(before),
                Err(_) => before,
            };
            assert!(current.period.left <= current.period.hours);
            assert!(before.period.start_ms < before.period.end_ms);
            Some((before.period, current.period))
        } else {
            None
        };
        self.change(|account, _, now| {
            let reserved = account.today.unconfirmed_calls;
            let spent = account.today.metered_calls;
            let resume_ms = account.sandbox_resume_ms;
            account.ramp(self.account, now);
            if let Some((before, current)) = periods {
                account.settle_capacity(before, current, self.account.jar.at_ms, now);
            } else {
                assert_eq!(account.sandbox_resume_ms, resume_ms);
            }
            assert_eq!(account.today.unconfirmed_calls, reserved);
            assert_eq!(account.today.metered_calls, spent);
            Ok(())
        })
    }
}

pub fn status(capacity: &impl Capacity, model_name: &str) -> Result<Value> {
    let name = capacity.name();
    ensure!(name != model_name, "conflicting provider names");
    for key in [name, model_name] {
        ensure!(
            !matches!(key, "" | "provider_budget_ready" | "wait_ms"),
            "invalid provider name"
        );
    }
    let mut report = Availability::observe(capacity)?;
    let now = now_ms()?;
    let (account, _) = ledger::read(&storage_home()?, now)?;
    let wait = report.wait_ms(account, now);
    let ready = report.blocked.is_none() && report.parallel_starts > 0 && wait == 0;
    if ready {
        assert!(account.retry_ms <= now);
        assert!(account.sandbox_resume_ms <= now);
        assert!(report.retry_at_ms <= now);
        assert!(account.width() > 0);
    }
    report.details["blocked"] = json!(report.blocked);
    report.details["resume_in_ms"] = json!(account.sandbox_resume_ms.saturating_sub(now));
    Ok(json!({
        "provider_budget_ready":ready,
        "wait_ms": wait,
        (model_name):{
            "flights":account.flights,"admissible":account.width(),
            "source":"local_rate_card",
            "estimated_left_usd":account.jar.left_usd,"cap_usd":account.jar.cap_usd,
            "refill_usd_per_hour":USD_HOUR,"daily_limit_usd":account.day_usd,
            "left_today_usd":account.day_left_usd().max(0.0),
            "full_in_ms":account.jar.refill_ms(account.jar.cap_usd),"run_usd":RUN_USD,
            "resting":account.resting,"retry_in_ms":account.retry_ms.saturating_sub(now),
            "last_refusal":account.last_refusal,"today_utc":account.today,
            "reserved_usd":account.today.reserved_usd()
        },
        (name):report.details
    }))
}
