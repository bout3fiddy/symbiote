mod ledger;

use crate::sandbox::{Availability, Capacity};
use anyhow::{Result, ensure};
pub(crate) use ledger::Books;
pub use ledger::store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use symbiote_core::pace::{Account, HUNT_USD, RUN_USD, USD_DAY, USD_HOUR};
use symbiote_core::request::{Charge, Listed, Sent};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_engine::{Origin, Repo, storage_home};

const SIMULATION_BUFFER_USD: f64 = 0.40;
const _: () = {
    assert!(RUN_USD * WORKERS_MAX as f64 <= USD_DAY);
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
        let sandbox = if let Some(source) = capacity {
            let report = Availability::observe(source.as_ref())?;
            Some(SandboxBudget { source, report })
        } else {
            None
        };
        let (account, now) = ledger::change(home, |books| Ok((books.account, books.now)))?;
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
        self.change(|books| {
            let (account, now) = (&mut books.account, books.now);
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

    pub(crate) fn change<T>(&self, work: impl FnOnce(&mut Books<'_>) -> Result<T>) -> Result<T> {
        ledger::change(&self.home, work)
    }

    pub fn send(&self, model: &str, origin: Option<&Origin>) -> Result<Result<Sent, u64>> {
        assert!(!model.is_empty());
        assert!(origin.is_none_or(|from| from.run > 0));
        self.change(|books| books.send(model, origin))
    }

    pub fn settle(&self, sent: &Sent, charge: &Charge) -> Result<()> {
        assert!(sent.id > 0);
        self.change(|books| books.settle(sent, charge))
    }

    pub fn ended(&self, sent: &Sent) -> Result<()> {
        assert!(sent.charge.is_none());
        self.change(|books| books.ended(sent.id))
    }

    pub fn cut_off(&self, project: &str) -> Result<usize> {
        self.change(|books| books.cut_off(project))
    }

    pub fn enter(&self, repo: &Repo) -> Result<()> {
        let project = repo.project();
        let bills = self.change(|books| books.paid(&project))?;
        for bills in bills.chunk_by(|one, next| one.run == next.run) {
            let run = bills[0].run;
            assert!(run > 0);
            match repo.enter(run, bills) {
                Ok(entered) => self.change(|books| books.entered(&entered))?,
                Err(error) => eprintln!("What run {run} cost isn't in its record: {error:#}"),
            }
        }
        Ok(())
    }

    pub fn due(&self) -> Result<Vec<Sent>> {
        self.change(|books| books.due())
    }

    pub fn claim(&self, sent: &Sent, rows: Option<&[Listed]>) -> Result<Option<Charge>> {
        self.change(|books| {
            let own = books.sent(sent.id)?;
            assert_eq!(own.id, sent.id);
            assert_eq!(own.model, sent.model);
            if own.charge.is_some() {
                return Ok(own.charge);
            }
            let near = books.near(&own)?;
            let charge = own.reconcile(rows, &near, books.now);
            match &charge {
                Some(charge) => books.settle(&own, charge)?,
                None => books.look_again(&own)?,
            }
            Ok(charge)
        })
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
        self.change(|books| {
            let (account, now) = (&mut books.account, books.now);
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
    let home = storage_home()?;
    let (account, now) = ledger::change(&home, |books| Ok((books.account, books.now)))?;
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
