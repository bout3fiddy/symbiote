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
use symbiote_core::request::Charge;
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
