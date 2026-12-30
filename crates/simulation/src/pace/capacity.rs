use super::ledger;
use crate::copies::FOLDERS;
use crate::samples::Sample;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use symbiote_core::pace::{Account, DAY_MS, HOUR_MS, Month};
use symbiote_core::request::{Charge, OPEN_MAX};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_core::{Lens, Reply, Step};
use symbiote_engine::process::MODEL_KEY;
use symbiote_engine::{Plan, RUNNER, Repo, Sheet, now_ms};
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::check_sandbox;
use symbiote_providers::machine::Machine;
use symbiote_providers::sandbox::{Availability, Capacity, Monthly, Sandbox, Unavailable};
use tempfile::tempdir;

pub(crate) fn replay() -> Result<()> {
    shared_capacity()?;
    reservation_width()?;
    global_slots()?;
    local_workers()?;
    super::keys::supply()?;
    ledger::conservation()?;
    independent_capacity()?;
    damaged_ledger()?;
    ledger::replay()?;
    daily_limit()?;
    provider_pacing()?;
    failed_refresh()?;
    monthly_rate();
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Offer {
    Free,
    Three,
    Blocked,
    Excess,
    Missing,
    Delayed,
    Exhausted,
    InvalidRetry,
}

impl Capacity for Offer {
    fn name(&self) -> &'static str {
        "scripted"
    }

    fn available(&self) -> Result<Availability> {
        Ok(Availability {
            blocked: matches!(self, Self::Blocked).then_some("no starts"),
            parallel_starts: match self {
                Self::Free | Self::Exhausted => 2,
                Self::Three => 3,
                Self::Blocked | Self::Missing | Self::Delayed | Self::InvalidRetry => 0,
                Self::Excess => WORKERS_MAX + 1,
            },
            retry_at_ms: match self {
                Self::Delayed => now_ms()? + 2 * DAY_MS,
                Self::InvalidRetry => u64::MAX,
                _ => 0,
            },
            monthly: if matches!(self, Self::Exhausted) {
                let now = now_ms()?;
                Some(Monthly {
                    period: Month {
                        start_ms: now - DAY_MS,
                        end_ms: now + DAY_MS,
                        hours: 10.0,
                        left: 0.0,
                    },
                    run_secs: 60,
                })
            } else {
                None
            },
            details: json!({}),
        })
    }
}

pub(crate) fn fill(home: &Path, usd: f64) -> Result<()> {
    let sql = "UPDATE account SET record = json_set(record, '$.jar.left_usd', ?1)";
    let filled = store(home).change(|db| Ok(db.execute(sql, [usd])?))?;
    assert_eq!(filled, 1);
    Ok(())
}

fn independent_capacity() -> Result<()> {
    let dir = tempdir()?;
    for offer in [
        Offer::Blocked,
        Offer::Excess,
        Offer::Missing,
        Offer::InvalidRetry,
        Offer::Exhausted,
    ] {
        let Err(error) = Pace::acquire_in(dir.path(), Some(Box::new(offer))) else {
            bail!("accepted blocked or malformed sandbox capacity");
        };
        let marker = error
            .downcast_ref::<Unavailable>()
            .context("missing cause")?;
        assert_eq!(marker.0, "sandbox_unavailable");
        let books = store(dir.path());
        let accounts: Vec<Value> = books.read("SELECT record FROM account", ())?;
        assert!(accounts.is_empty(), "a refused start changed the ledger");
    }
    let waiting = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Delayed)))?;
    assert!(waiting.wait_ms > 0);
    assert_eq!((waiting.width(), waiting.room), (0, 0));
    drop(waiting);
    let pace = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert_eq!(pace.wait_ms, 0);
    assert_eq!((pace.width(), pace.room), (2, 2));
    let other = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert_eq!(other.width(), 2, "one project blocks another");
    assert!(other.need()? < -0.9, "saves with all of it left");
    assert_eq!(pace.live_width()?, 2);
    let day = "UPDATE account SET record = json_set(record, '$.today.estimated_usd', ?1)";
    let used = |usd: f64| store(dir.path()).change(|db| Ok(db.execute(day, [usd])?));
    let sent = other.send("any", None)?.ok().context("held back")?;
    assert_eq!(used(1.8)?, 1);
    other.settle(&sent, &Charge::Answered(2_400_000_000))?;
    for project in [&pace, &other] {
        let width = project.live_width()?;
        assert_eq!(width, 1, "ignores what another project spent");
        project.finish()?;
    }
    assert_eq!(used(other.accounts()[MODEL_KEY].day_usd)?, 1);
    assert!(other.need()? > 0.9, "counts a day that is used up");
    assert_eq!(used(2.4)?, 1);
    let inference = Pace::acquire_in(dir.path(), None)?;
    assert_eq!(inference.wait_ms, 0);
    assert_eq!((inference.width(), inference.room), (0, 0));
    fill(dir.path(), 0.0)?;
    let poor = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert!(poor.wait_ms > 0);
    assert_eq!((poor.width(), poor.room), (0, 2));
    assert_eq!(poor.live_width()?, 0);
    assert!(poor.need()? > 0.9, "spends freely with nothing left");
    fill(dir.path(), 1.0)?;
    assert!((0.0..0.9).contains(&poor.need()?));
    let width = poor.live_width()?;
    assert_eq!(width, 2, "waits on though the allowance is back");
    inference.finish()?;
    Ok(())
}

fn damaged_ledger() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let spend = |nano_usd| -> Result<()> {
        let sent = pace.send("any", None)?.ok().context("held back")?;
        pace.settle(&sent, &Charge::Answered(nano_usd))
    };
    spend(500_000_000)?;
    assert_eq!(pace.accounts()[MODEL_KEY].jar.left_usd, 3.0);
    for (field, value) in [("$.today.estimated_usd", -1), ("$.boat_resume_ms", 0)] {
        let sql = "UPDATE account SET record = json_set(record, ?1, ?2)";
        let books = store(dir.path());
        let good: Vec<Value> = books.read("SELECT record FROM account", ())?;
        assert_eq!(books.change(|db| Ok(db.execute(sql, (field, value))?))?, 1);
        assert!(Pace::acquire_in(dir.path(), None).is_err(), "took {field}");
        let good = good[0].to_string();
        books.change(|db| Ok(db.execute("UPDATE account SET record = ?1", [good])?))?;
    }
    let today = Pace::acquire_in(dir.path(), None)?.accounts()[MODEL_KEY].today;
    assert_eq!((today.estimated_usd, today.metered_calls), (0.5, 1));
    Ok(())
}

fn provider_pacing() -> Result<()> {
    use symbiote_core::pace::{RateHints, Refusal};
    let dir = tempdir()?;
    let home = dir.path();
    let marker = home.join(format!("provider-paced-{MODEL_KEY}"));
    let limits = json!({(MODEL_KEY): {"usd_per_day": 0.5, "requests_at_once": 2}});
    fs::write(home.join("budget.json"), limits.to_string())?;
    let now = DAY_MS + HOUR_MS;
    let at = |ms| Pace::at(home, now + ms);
    let send = |pace: &Pace| pace.send("any", None)?.ok().context("held back");
    let pace = at(0)?;
    let sent = send(&pace)?;
    pace.settle(&sent, &Charge::Answered(4_000_000_000))?;
    assert!(at(0)?.wait_ms > 0);
    fs::write(&marker, "")?;
    let ready = at(0)?;
    assert_eq!(ready.accounts()[MODEL_KEY].ready(now), 2);
    let first = send(&ready)?;
    let hints = RateHints {
        min_remaining: Some(1),
        reset_secs: Some(60),
        window_exhausted: false,
    };
    ready.observe_limits(&first, hints)?;
    let second = send(&ready)?;
    assert!(ready.send("any", None)?.is_err());
    assert_eq!(ready.refused(&first, Refusal::Allowance, 17)?, 17_000);
    ready.observe_limits(&second, hints)?;
    ready.settle(&second, &Charge::Answered(100_000_000))?;
    let paused = at(16_999)?;
    assert_eq!(paused.wait_ms, 1);
    assert_eq!(paused.send("any", None)?.unwrap_err(), 1);
    let resumed = at(17_000)?;
    let account = resumed.accounts()[MODEL_KEY];
    assert_eq!(account.ready(now + 17_000), 2);
    assert_eq!(account.today.metered_calls, 2);
    assert_eq!(account.today.unconfirmed_calls, 0);
    assert_eq!(account.today.estimated_usd, 4.1);
    for _ in 0..2 {
        let sent = send(&resumed)?;
        resumed.settle(&sent, &Charge::Answered(1_000_000_000_000))?;
    }
    fs::remove_file(marker)?;
    let capped = at(17_001)?;
    assert!(capped.wait_ms > 0);
    assert!(capped.accounts()[MODEL_KEY].today.estimated_usd > 2_000.0);
    assert_eq!(at(DAY_MS)?.accounts()[MODEL_KEY].today.estimated_usd, 0.0);
    Ok(())
}

fn daily_limit() -> Result<()> {
    let dir = tempdir()?;
    let limit =
        || Pace::acquire_in(dir.path(), None).map(|pace| pace.accounts()[MODEL_KEY].day_usd);
    assert_eq!(limit()?, 5.0, "spends freely before anyone set a limit");
    for (text, expected) in [
        (r#"{"BOUNDLESS_API_KEY":{"usd_per_day":72}}"#, Some(72.0)),
        (r#"{"BOUNDLESS_API_KEY":{"usd_per_day":0.5}}"#, Some(0.5)),
        ("{}", Some(5.0)),
        (
            r#"{"BOUNDLESS_API_KEY":{"usd_per_day":240,"requests_at_once":32}}"#,
            Some(240.0),
        ),
        (r#"{"BOUNDLESS_API_KEY":{"usd_per_day":240.5}}"#, None),
        (r#"{"BOUNDLESS_API_KEY":{"requests_at_once":33}}"#, None),
        (r#"{"BOUNDLESS_API_KEY":{"requests_at_once":0}}"#, None),
        (r#"{"BOUNDLESS_API_KEY":{"usd_per_day":0.4}}"#, None),
        (r#"{"BOUNDLESS_API_KEY":{"usd_per_hour":1}}"#, None),
        (r#"{"BOUNDLESS_API_KEY":{}}"#, Some(5.0)),
        (r#"{"PATH":{}}"#, None),
        (r#"{"BOUNDLESS_API_KEY=x":{}}"#, None),
        ("5", None),
    ] {
        fs::write(dir.path().join("budget.json"), text)?;
        assert_eq!(limit().ok(), expected, "misread {text}");
    }
    fs::write(dir.path().join("budget.json"), " ".repeat(4097))?;
    assert!(limit().is_err(), "read an oversized limit");
    Ok(())
}

struct LostRefresh(Arc<AtomicUsize>);

impl Capacity for LostRefresh {
    fn name(&self) -> &'static str {
        "monthly"
    }

    fn available(&self) -> Result<Availability> {
        if self.0.fetch_add(1, Ordering::Relaxed) != 0 {
            bail!("capacity refresh unavailable");
        }
        let now = now_ms()?;
        let mut report = Offer::Free.available()?;
        report.monthly = Some(Monthly {
            period: Month {
                start_ms: now - DAY_MS,
                end_ms: now + DAY_MS,
                hours: 10.0,
                left: 1.0,
            },
            run_secs: 60,
        });
        Ok(report)
    }
}

fn failed_refresh() -> Result<()> {
    let dir = tempdir()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let capacity = LostRefresh(calls.clone());
    let pace = Pace::acquire_in(dir.path(), Some(Box::new(capacity)))?;
    assert_eq!(pace.width(), 2);
    let at = now_ms()?;
    let sent = pace.send("any", None)?.ok().context("held back")?;
    pace.settle(&sent, &Charge::Answered(3_000_000_000))?;
    pace.finish()?;
    drop(pace);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let inference = Pace::acquire_in(dir.path(), None)?;
    let saved = inference.accounts()[MODEL_KEY];
    assert_eq!(saved.today.estimated_usd, 3.0);
    assert_eq!(saved.today.metered_calls, 1);
    assert!(saved.sandbox_resume_ms > at);
    let closed = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert_eq!((closed.width(), closed.room), (0, 0));
    assert!(saved.resting);
    assert!(inference.wait_ms > 0);
    assert!(inference.wait_ms <= HOUR_MS);
    inference.finish()?;
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    Ok(())
}

fn monthly_rate() {
    let before = Month {
        start_ms: 0,
        end_ms: 2 * DAY_MS,
        hours: 10.0,
        left: 5.0,
    };
    let mut account = Account::new(DAY_MS);
    let current = Month {
        left: 4.0,
        ..before
    };
    account.settle_capacity(before, current, DAY_MS - HOUR_MS, DAY_MS);
    assert_eq!(account.sandbox_resume_ms, DAY_MS + HOUR_MS / 2);
    account.settle_capacity(before, current, DAY_MS - 2 * HOUR_MS, DAY_MS);
    assert_eq!(account.sandbox_resume_ms, DAY_MS);
    let renewed = Month {
        start_ms: DAY_MS,
        end_ms: 3 * DAY_MS,
        ..current
    };
    account.settle_capacity(before, renewed, DAY_MS - HOUR_MS, DAY_MS);
    assert_eq!(account.sandbox_resume_ms, DAY_MS);
    assert_eq!(account.today.metered_calls, 0);
}

struct ScriptedRunner(u32);

impl Sandbox for ScriptedRunner {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, _: &Plan, root: &Path) -> Result<Vec<u8>> {
        assert!(root.join(RUNNER).is_file());
        assert!(self.0 < 2);
        self.0 += 1;
        if self.0 == 2 {
            return Err(Unavailable("fixture_unavailable").into());
        }
        let result = json!({
            "checks":true, "probes":[], "guards":[],
            "timings":[{"phase":"check","index":0,"code":0,"duration_ms":42}]
        });
        Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes())
    }
}

pub(crate) fn substitute_sandbox(repo: &Repo, case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    let plan = repo.plan_at(
        "HEAD",
        case.path,
        Lens::Break,
        "fixture",
        Some(case.runtime),
    )?;
    let snapshot = repo.snapshot(&plan)?;
    let mut runner = ScriptedRunner(0);
    assert_eq!(pace.width(), 2);
    let mut sheet = Sheet::default();
    let result = check_sandbox(&mut runner, &Step::Baseline, &plan, &snapshot, &mut sheet)?;
    assert!(matches!(result, Reply::Baseline));
    assert_eq!(sheet.meter.checks.len(), 1);
    assert_eq!(sheet.meter.checks[0].duration_ms, 42);
    assert!(!snapshot.path().join(RUNNER).try_exists()?);
    let Err(error) = check_sandbox(&mut runner, &Step::Baseline, &plan, &snapshot, &mut sheet)
    else {
        bail!("ignored sandbox outage");
    };
    let cause = error
        .downcast_ref::<Unavailable>()
        .context("missing outage")?;
    assert_eq!(cause.0, "fixture_unavailable");
    assert_eq!(runner.0, 2);
    assert!(!snapshot.path().join(RUNNER).try_exists()?);
    pace.finish()
}

fn shared_capacity() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    super::keys::write_plans(home, super::keys::BOTH)?;
    let acquire = || Pace::acquire_in(home, Some(Box::new(Offer::Three)));
    let pace = acquire()?;
    assert_eq!(pace.width(), 3);
    let sent = pace.reserve("first", None, None, |key| key == MODEL_KEY)?;
    let sent = sent.ok().context("missing first reservation")?;
    let other = pace.reserve("second", None, None, |key| key != MODEL_KEY)?;
    let other = other.ok().context("missing second reservation")?;
    pace.settle(&other, &Charge::Refused)?;
    let sql = "UPDATE account SET record = json_set(record, '$.sandbox_resume_ms', ?1)
        WHERE key <> ?2";
    let resume = now_ms()? + HOUR_MS;
    let changed = store(home).change(|db| Ok(db.execute(sql, (resume, MODEL_KEY))?))?;
    assert_eq!(changed, 1);
    assert_eq!(pace.live_width()?, 1, "busy or paused places reused");
    assert_eq!(acquire()?.width(), 1);
    let small = |key: &str| key == MODEL_KEY;
    let last = pace.reserve("second", None, None, small)?;
    let last = last.ok().context("missing last place")?;
    let full = acquire()?;
    assert_eq!(full.width(), 0);
    assert!(full.wait_ms > 0);
    pace.settle(&last, &Charge::Refused)?;
    let live = pace.supply(|_| true)?;
    assert_eq!((live.inference_starts, live.sandbox_starts), (7, 1));
    let paused = pace.supply(|key| key != MODEL_KEY)?;
    assert_eq!((paused.inference_starts, paused.sandbox_starts), (6, 0));
    pace.ended(&sent)?;
    assert_eq!(pace.live_width()?, 2);
    pace.settle(&sent, &Charge::Refused)?;
    assert_eq!(pace.live_width()?, 2);
    let run = ledger::origin("a", 1);
    let owned = pace.reserve("first", Some(&run), None, small)?;
    let owned = owned.ok().context("missing worker place")?;
    let supply = pace.supply(small)?;
    assert_eq!(supply.worker_ceiling, 2);
    assert_eq!(supply.sandbox_starts, 1);
    pace.settle(&owned, &Charge::Refused)
}

fn reservation_width() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let budget = home.join("budget.json");
    let limits = json!({(MODEL_KEY): {"usd_per_day": 0.75, "requests_at_once": 2}});
    fs::write(&budget, limits.to_string())?;
    let acquire = || Pace::acquire_in(home, Some(Box::new(Offer::Three)));
    let fixed = acquire()?;
    let run = ledger::origin("a", 1);
    for (owner, expected) in [(None, 1), (Some(&run), 2)] {
        let sent = fixed.send("any", owner)?.ok().context("missing hold")?;
        let plan = fixed.supply(|_| true)?;
        assert_eq!((plan.inference_starts, plan.sandbox_starts), (1, 1));
        assert_eq!(fixed.live_width()?, expected);
        assert_eq!(acquire()?.width(), 1);
        fixed.settle(&sent, &Charge::Refused)?;
    }

    fs::write(&budget, "{}")?;
    fill(home, 0.55)?;
    let limited = acquire()?;
    let sent = limited.send("any", Some(&run))?;
    let sent = sent.ok().context("missing hold")?;
    let hourly = limited.supply(|_| true)?;
    assert_eq!(hourly.inference_starts, 4);
    assert_eq!(hourly.worker_ceiling, 3);
    limited.settle(&sent, &Charge::Refused)?;
    fill(home, 0.0)?;
    assert_eq!(limited.live_width()?, 0);
    fs::write(home.join(format!("provider-paced-{MODEL_KEY}")), "")?;
    assert_eq!(limited.live_width()?, 3);
    assert_eq!(acquire()?.width(), 3);
    Ok(())
}

fn global_slots() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    super::keys::write_plans(home, super::keys::BOTH)?;
    let acquire = || Pace::acquire_in(home, Some(Box::new(Offer::Three)));
    let run = ledger::origin("a", 1);
    let pace = acquire()?;
    let small = |key: &str| key == MODEL_KEY;
    for id in 2..OPEN_MAX {
        let owner = ledger::origin("a", id as u64);
        let sent = pace.reserve("any", Some(&owner), None, |key| !small(key))?;
        pace.ended(&sent.ok().context("missing open request")?)?;
    }
    assert_eq!(pace.supply(small)?.inference_starts, 2);
    let sent = pace.reserve("any", Some(&run), None, small)?;
    let sent = sent.ok().context("missing assigned place")?;
    let last = pace.supply(small)?;
    assert_eq!((last.inference_starts, last.sandbox_starts), (1, 1));
    assert_eq!(pace.supply(|key| !small(key))?.worker_ceiling, 1);
    assert_eq!(pace.live_width()?, 2);
    assert_eq!(acquire()?.width(), 1);
    let extra = pace.reserve("any", None, None, small)?;
    let extra = extra.ok().context("missing last global place")?;
    let full = pace.supply(|_| true)?;
    assert_eq!((full.inference_starts, full.sandbox_starts), (0, 0));
    assert_eq!(full.worker_ceiling, 1);
    assert_eq!(pace.supply(|key| !small(key))?.worker_ceiling, 0);
    assert!(pace.send("any", None).is_err());
    assert_eq!(acquire()?.width(), 0);
    pace.settle(&extra, &Charge::Refused)?;
    pace.settle(&sent, &Charge::Refused)?;
    assert_eq!(pace.live_width()?, 2);
    assert_eq!(acquire()?.width(), 2);
    Ok(())
}

fn local_workers() -> Result<()> {
    use std::collections::BTreeSet;
    use symbiote_core::pace::Refusal;
    let dir = tempdir()?;
    let home = dir.path();
    let plans = json!({(MODEL_KEY): {"usd_per_day": 1.5, "requests_at_once": 4}});
    fs::write(home.join("budget.json"), plans.to_string())?;
    let acquire = || Pace::acquire_in(home, Some(Box::new(Offer::Three)));
    let (a, b) = (acquire()?, acquire()?);
    let send = |pace: &Pace, owner| pace.send("any", owner)?.ok().context("missing place");
    let (alice, bob) = (ledger::origin("a", 1), ledger::origin("b", 1));
    let runs = BTreeSet::from([1]);
    let first = send(&a, Some(&alice))?;
    let second = send(&a, Some(&alice))?;
    let foreign = b.live_width_for("b", &runs)?;
    let own = send(&b, Some(&bob))?;
    let shared = a.live_width_for("a", &runs)?;
    let absent = b.live_width_for("b", &BTreeSet::from([2]))?;
    let unassigned = send(&a, None)?;
    let full = b.live_width_for("b", &runs)?;
    for sent in [first, second, own, unassigned] {
        a.settle(&sent, &Charge::Refused)?;
    }

    super::keys::write_plans(home, [(3, None), (2, None)])?;
    let pace = acquire()?;
    let small = |key: &str| key == MODEL_KEY;
    let reserve = || {
        let call = pace.reserve("any", Some(&alice), None, small)?;
        call.ok().context("held")
    };
    let (pending, duplicate, refused) = (reserve()?, reserve()?, reserve()?);
    pace.refused(&refused, Refusal::Allowance, 60)?;
    assert_eq!(pace.supply(small)?.inference_starts, 0);
    assert_eq!(pace.supply(|_| true)?.sandbox_starts, 2);
    let paused = pace.live_width_for("a", &runs)?;
    let other = pace.live_width_for("b", &runs)?;
    pace.settle(&pending, &Charge::Refused)?;
    pace.settle(&duplicate, &Charge::Refused)?;
    let widths = (foreign, shared, absent, full, paused, other);
    assert!(widths == (2, 2, 1, 1, 3, 2), "{widths:?}");
    Ok(())
}
