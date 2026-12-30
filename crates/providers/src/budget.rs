mod ledger;

use crate::sandbox::{Availability, Capacity};
use anyhow::{Result, ensure};
pub use ledger::{Accounts, due, index_days, project_today, spent, spent_today, store};
pub(crate) use ledger::{Books, keys};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use symbiote_core::pace::{Account, Daily, RUN_USD, RateHints, Refusal, Supply, USD_DAY};
use symbiote_core::request::{Charge, Listed, OPEN_MAX, Sent};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_engine::{Origin, Repo, now_ms, storage_home};

const _: () = {
    assert!(RUN_USD * WORKERS_MAX as f64 <= USD_DAY);
};

struct SandboxBudget {
    source: Box<dyn Capacity>,
    report: Availability,
}

pub struct Pace {
    home: PathBuf,
    clock: Option<AtomicU64>,
    accounts: Accounts,
    width: usize,
    sandbox: Option<SandboxBudget>,
    pub wait_ms: u64,
    pub room: usize,
}

impl Pace {
    pub fn inference() -> Result<Self> {
        Self::acquire_in(&storage_home()?, None)
    }

    pub fn acquire_in(home: &Path, capacity: Option<Box<dyn Capacity>>) -> Result<Self> {
        Self::acquire_for(home, capacity, |_| true)
    }

    pub fn acquire_for(
        home: &Path,
        capacity: Option<Box<dyn Capacity>>,
        local: impl Fn(&str) -> bool,
    ) -> Result<Self> {
        Self::acquire(home, capacity, local, None)
    }

    pub fn at(home: &Path, now: u64) -> Result<Self> {
        let pace = Self::acquire(home, None, |_| true, Some(now))?;
        assert_eq!(pace.now_ms()?, now);
        assert_eq!(pace.room, 0);
        Ok(pace)
    }

    pub fn now_ms(&self) -> Result<u64> {
        assert!(self.clock.is_none() || self.sandbox.is_none());
        self.clock
            .as_ref()
            .map_or_else(now_ms, |at| Ok(at.load(Ordering::SeqCst)))
    }

    pub(crate) fn sleep_ms(&self, ms: u64) {
        assert!(ms > 0);
        if let Some(at) = &self.clock {
            let before = at.fetch_add(ms, Ordering::SeqCst);
            assert!(before.checked_add(ms).is_some());
        } else {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
    }

    fn acquire(
        home: &Path,
        capacity: Option<Box<dyn Capacity>>,
        local: impl Fn(&str) -> bool,
        clock: Option<u64>,
    ) -> Result<Self> {
        let sandbox = if let Some(source) = capacity {
            let report = Availability::observe(source.as_ref())?;
            Some(SandboxBudget { source, report })
        } else {
            None
        };
        let (accounts, now, room, width) = ledger::change(
            home,
            || clock.map_or_else(now_ms, Ok),
            |books| {
                let mut accounts = books.accounts.clone();
                accounts.retain(|key, _| local(key));
                ensure!(!accounts.is_empty(), "no configured key available here");
                let room = sandbox.as_ref();
                let room = room.map_or(0, |budget| budget.report.room(&accounts, books.now));
                let width = if room > 0 {
                    let supply = books.supply(room, |key| accounts.contains_key(key))?;
                    supply.sandbox_starts
                } else {
                    0
                };
                Ok((accounts, books.now, room, width))
            },
        )?;
        let wait_ms = if let Some(budget) = &sandbox {
            let wait = budget.report.wait_ms(&accounts, now);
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
                assert!(budget.report.retry_at_ms <= now);
            }
            if wait == 0 && width == 0 {
                ledger::BLOCKED_MS
            } else {
                wait
            }
        } else {
            inference_wait_ms(&accounts, now)
        };
        assert!(wait_ms > 0 || accounts.values().any(|account| account.ready(now) > 0));
        assert!(width <= room);
        assert!(room <= WORKERS_MAX);
        Ok(Self {
            home: home.to_owned(),
            clock: clock.map(AtomicU64::new),
            accounts,
            width,
            sandbox,
            wait_ms,
            room,
        })
    }

    pub fn width(&self) -> usize {
        if self.wait_ms > 0 {
            return 0;
        }
        assert!(self.width <= self.room);
        self.width
    }

    pub fn supply(&self, eligible: impl Fn(&str) -> bool) -> Result<Supply> {
        self.change(|books| {
            let local = |key: &str| self.accounts.contains_key(key) && eligible(key);
            books.supply(self.room, local)
        })
    }

    pub fn accounts(&self) -> &Accounts {
        assert!(!self.accounts.is_empty());
        assert!(self.accounts.values().all(Account::valid));
        &self.accounts
    }

    pub fn project_width(&self, width: usize, limit_usd: f64) -> usize {
        assert!(width <= WORKERS_MAX);
        let nano = |usd: f64| (usd * 1e9).round() as u64;
        let total: u64 = self.accounts().values().map(|one| nano(one.day_usd)).sum();
        let share = nano(limit_usd).clamp(1, total) * width as u64;
        let places = share.div_ceil(total) as usize;
        assert!(places <= width);
        places
    }

    pub fn live_width_for(&self, project: &str, asking: &BTreeSet<u64>) -> Result<usize> {
        assert!(!project.is_empty());
        assert!(!asking.contains(&0));
        self.change(|books| {
            let supply = books.supply(self.room, |key| self.accounts.contains_key(key))?;
            let assigned = books.assigned(project, asking)?;
            let width = (supply.sandbox_starts + assigned).min(self.room);
            assert!(width >= supply.sandbox_starts);
            assert!(width <= supply.sandbox_starts + asking.len());
            Ok(width)
        })
    }

    pub fn live_width(&self) -> Result<usize> {
        let width = self.supply(|_| true)?.worker_ceiling;
        assert!(self.sandbox.is_some() || width == 0);
        assert!(width <= self.room);
        Ok(width)
    }

    pub fn urgent_ready(&self) -> Result<bool> {
        assert!(self.sandbox.is_some());
        assert!(self.room > 0);
        self.change(|books| {
            let mut local = self
                .accounts
                .keys()
                .filter_map(|key| books.accounts.get(key));
            Ok(local.any(|account| account.urgent_ready(books.now)))
        })
    }

    pub fn need(&self) -> Result<f64> {
        self.change(|books| {
            let accounts = self
                .accounts
                .keys()
                .filter_map(|key| books.accounts.get(key));
            let (left, cap) = accounts.fold((0.0, 0.0), |(left, cap), account| {
                let own = if account.provider_paced {
                    account.jar.left_usd
                } else {
                    account.jar.left_usd.min(account.day_left_usd())
                };
                (left + own.max(0.0), cap + account.jar.cap_usd)
            });
            ensure!(cap > 0.0, "no configured key available here");
            assert!(left >= 0.0);
            assert!(left <= cap);
            let need = 1.0 - 2.0 * left / cap;
            assert!(need.abs() <= 1.0);
            Ok(need)
        })
    }

    pub(crate) fn change<T>(&self, work: impl FnOnce(&mut Books<'_>) -> Result<T>) -> Result<T> {
        ledger::change(&self.home, || self.now_ms(), work)
    }

    pub fn send(&self, model: &str, origin: Option<&Origin>) -> Result<Result<Sent, u64>> {
        assert!(!model.is_empty());
        assert!(origin.is_none_or(|from| from.run > 0));
        self.reserve(model, origin, None, |_| true)
    }

    pub fn stay(&self, model: &str, origin: Option<&Origin>) -> Result<Result<Sent, u64>> {
        self.send(model, origin)
    }

    pub fn reserve(
        &self,
        model: &str,
        origin: Option<&Origin>,
        last_request: Option<u64>,
        available: impl Fn(&str) -> bool,
    ) -> Result<Result<Sent, u64>> {
        assert!(!model.is_empty());
        assert!(origin.is_none_or(|from| from.run > 0));
        let local = |key: &str| self.accounts.contains_key(key) && available(key);
        self.change(|books| books.send(model, origin, last_request, local))
    }

    pub fn settle(&self, sent: &Sent, charge: &Charge) -> Result<()> {
        assert!(sent.id > 0);
        self.change(|books| books.settle(sent, charge))
    }

    pub fn refused(&self, sent: &Sent, kind: Refusal, secs: u64) -> Result<u64> {
        assert!(secs > 0);
        self.change(|books| {
            books.settle(sent, &Charge::Refused)?;
            if let Some(account) = books.accounts.get_mut(&sent.key) {
                account.refused(kind, secs, books.now);
                assert_eq!(account.last_refusal, Some(kind));
                assert!(account.retry_ms >= books.now);
            }
            books.wait_ms(&self.accounts)
        })
    }

    pub fn observe_limits(&self, sent: &Sent, hints: RateHints) -> Result<()> {
        assert!(!sent.key.is_empty());
        self.change(|books| {
            if let Some(account) = books.accounts.get_mut(&sent.key) {
                account.observe_limits(hints, books.now);
                assert!(account.valid());
            }
            Ok(())
        })
    }

    pub fn ended(&self, sent: &Sent) -> Result<()> {
        assert!(sent.charge.is_none());
        self.change(|books| books.ended(sent.id))
    }

    pub fn runs_elsewhere(&self, project: &str) -> Result<usize> {
        self.change(|books| books.runs_elsewhere(project))
    }

    pub fn cut_off(&self, project: &str, others: &BTreeSet<u64>) -> Result<usize> {
        self.change(|books| books.cut_off(project, others))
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
        ledger::due_at(&self.home, self.now_ms()?)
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
            for (key, account) in &mut books.accounts {
                let Some(before) = self.accounts.get(key) else {
                    continue;
                };
                let (now, spent) = (books.now, account.today.metered_calls);
                if let Some((old, new)) = periods {
                    account.settle_capacity(old, new, before.jar.at_ms, now);
                }
                assert_eq!(account.today.metered_calls, spent);
            }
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
    let (accounts, now) = ledger::change(&home, now_ms, |books| {
        Ok((books.accounts.clone(), books.now))
    })?;
    let wait = report.wait_ms(&accounts, now);
    let ready = report.blocked.is_none() && report.parallel_starts > 0 && wait == 0;
    assert!(!ready || accounts.values().any(|account| account.ready(now) > 0));
    report.details["blocked"] = json!(report.blocked);
    let mut model = total(&accounts, now);
    let own = accounts.iter().map(|(key, account)| {
        let alone = Accounts::from([(key.clone(), *account)]);
        (key.clone(), total(&alone, now))
    });
    model["keys"] = own.collect::<serde_json::Map<_, _>>().into();
    Ok(json!({
        "provider_budget_ready":ready,
        "wait_ms": wait,
        (model_name):model,
        (name):report.details
    }))
}

fn total(accounts: &Accounts, now: u64) -> Value {
    assert!(!accounts.is_empty());
    let sum = |of: fn(&Account) -> f64| accounts.values().map(of).sum::<f64>();
    let least = |of: fn(&Account, u64) -> u64| accounts.values().map(|one| of(one, now)).min();
    let count = |of: fn(&Account) -> usize| accounts.values().map(of).sum::<usize>();
    let last = accounts.values().max_by_key(|account| account.retry_ms);
    let today = accounts
        .values()
        .fold(Daily::default(), |sum, one| sum + one.today);
    assert!(today.estimated_usd >= 0.0);
    assert!(today.unconfirmed_calls as usize <= OPEN_MAX);
    json!({
        "flights":count(|one| one.flights as usize),"admissible":count(Account::width),
        "source":"local_rate_card",
        "provider_paced_flights":count(|a| usize::from(a.provider_paced) * a.flights as usize),
        "estimated_left_usd":sum(|one| one.jar.left_usd),"cap_usd":sum(|one| one.jar.cap_usd),
        "refill_usd_per_hour":sum(|one| one.jar.hour_usd),"daily_limit_usd":sum(|one| one.day_usd),
        "left_today_usd":sum(|one| one.day_left_usd().max(0.0)),
        "full_in_ms":least(|one, _| one.jar.refill_ms(one.jar.cap_usd)),"run_usd":RUN_USD,
        "resting":accounts.values().all(|one| one.resting),
        "retry_in_ms":least(|one, now| one.retry_ms.saturating_sub(now)),
        "last_refusal":last.and_then(|one| one.last_refusal),"today_utc":today,
        "reserved_usd":today.reserved_usd()
    })
}

pub(crate) fn inference_wait_ms(accounts: &Accounts, now: u64) -> u64 {
    assert!(!accounts.is_empty());
    let waits = accounts
        .values()
        .map(|account| account.inference_wait_ms(now));
    let wait_ms = waits.min().unwrap_or_default();
    assert!(wait_ms > 0 || accounts.values().any(|account| !account.resting));
    wait_ms
}
