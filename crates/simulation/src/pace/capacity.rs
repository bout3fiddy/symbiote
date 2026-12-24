use crate::samples::Sample;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use symbiote_core::pace::{Account, DAY_MS, HOUR_MS, Month, OPEN_MAX, Sent};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_core::{Lens, Reply, Step};
use symbiote_engine::{RUNNER, Repo, Sheet, bounded, now_ms};
use symbiote_providers::budget::Pace;
use symbiote_providers::check_sandbox;
use symbiote_providers::model::Usage;
use symbiote_providers::sandbox::{Availability, Capacity, Monthly, Sandbox, Unavailable};
use tempfile::tempdir;

pub(crate) fn replay() -> Result<()> {
    independent_capacity()?;
    ledger_compatibility()?;
    open_requests()?;
    daily_limit()?;
    failed_refresh()?;
    monthly_rate();
    Ok(())
}

#[derive(Clone, Copy)]
enum Offer {
    Free,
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
                Self::Blocked | Self::Missing | Self::Delayed | Self::InvalidRetry => 0,
                Self::Excess => WORKERS_MAX + 1,
            },
            retry_at_ms: match self {
                Self::Delayed => now_ms()? + DAY_MS,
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
        assert_eq!(marker.event(), "sandbox_unavailable");
        assert!(!dir.path().join("pace.json").try_exists()?);
    }
    let waiting = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Delayed)))?;
    assert!(waiting.wait_ms > 0);
    assert_eq!(waiting.width(), 0);
    assert!(!waiting.spare(now_ms()?));
    drop(waiting);
    let pace = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert_eq!(pace.wait_ms, 0);
    assert_eq!(pace.width(), 2);
    assert!(pace.spare(now_ms()?));
    let other = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert_eq!(other.width(), 2, "one project blocks another");
    let mut baseline = pace.account_snapshot();
    assert_eq!(pace.live_width(&mut baseline, true)?, 2);
    let mut spent = Account::new(now_ms()?);
    spent.debit(Some(2.4), spent.jar.at_ms);
    fs::write(dir.path().join("pace.json"), serde_json::to_vec(&spent)?)?;
    for project in [&pace, &other] {
        let width = project.live_width(&mut baseline, true)?;
        assert_eq!(width, 1, "ignores what another project spent");
        project.finish()?;
    }
    let inference = Pace::acquire_in(dir.path(), None)?;
    assert_eq!(inference.wait_ms, 0);
    assert_eq!(inference.width(), 0);
    assert!(!inference.spare(now_ms()?));
    inference.finish()?;
    Ok(())
}

fn ledger_compatibility() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("pace.json");
    let at = now_ms()? + HOUR_MS;
    let mut account = Account::new(at);
    account.debit(Some(0.5), at);
    account.debit(None, at);
    account.sandbox_resume_ms = at + DAY_MS;
    let current = serde_json::to_value(account)?;
    let mut old = current.clone();
    old["boat_resume_ms"] = json!(account.sandbox_resume_ms);
    fs::write(&path, serde_json::to_vec(&old)?)?;
    assert!(Pace::acquire_in(dir.path(), None).is_err());
    let fields = old.as_object_mut().context("missing account")?;
    fields.remove("sandbox_resume_ms");
    fields.remove("flights");
    fields.remove("cooldown_ms");
    fs::write(&path, serde_json::to_vec(&old)?)?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    assert!(pace.wait_ms <= HOUR_MS);
    assert_eq!(pace.account_snapshot().today.unconfirmed_calls, 0);
    assert_eq!(pace.account_snapshot().today.metered_calls, 1);
    assert_eq!(pace.account_snapshot().jar.left_usd, 2.25);
    pace.finish()?;
    drop(pace);
    let saved: Value = serde_json::from_slice(&bounded(&path, 4096)?)?;
    assert!(saved.get("sandbox_resume_ms").is_none());
    old["flights"] = current["flights"].clone();
    old["cooldown_ms"] = current["cooldown_ms"].clone();
    old["today"]["unconfirmed_calls"] = json!(0);
    assert_eq!(saved, old);
    let resumed = Pace::acquire_in(dir.path(), Some(Box::new(Offer::Free)))?;
    assert!(resumed.wait_ms >= DAY_MS);
    assert!(!resumed.spare(at));
    assert_eq!(resumed.width(), 0);
    drop(resumed);
    old["today"]["estimated_usd"] = json!(-1);
    fs::write(&path, serde_json::to_vec(&old)?)?;
    assert!(Pace::acquire_in(dir.path(), None).is_err());
    Ok(())
}

fn open_requests() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("budget.json"), r#"{"usd_per_day":72}"#)?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let left = || Pace::acquire_in(dir.path(), None).map(|pace| pace.account_snapshot());
    let send = || pace.send("any")?.ok().context("held back");
    let [cut, lost, killed] = [send()?, send()?, send()?];
    let other = Pace::acquire_in(dir.path(), None)?;
    assert_eq!(other.open()?.len(), 3, "a restart forgets what it sent");
    assert_eq!(left()?.today.reserved_usd(), 0.75);
    let cut = other.ended(cut)?;
    assert!(other.reconcile(&cut, |_| Ok(None))?.is_none());
    assert_eq!(other.open()?.len(), 3, "gave up before the list knew");
    let price = Usage {
        estimated_nano_usd: Some(50_000_000),
        ..Default::default()
    };
    for _ in 0..2 {
        other.reconcile(&cut, |_| Ok(Some(price)))?;
        let today = left()?.today;
        assert_eq!((today.estimated_usd, today.metered_calls), (0.05, 1));
        assert_eq!(today.unconfirmed_calls, 2, "settled one request twice");
    }
    assert!(other.reconcile(&lost, |_| bail!("no list")).is_err());
    assert!(other.reconcile(&killed, |_| Ok(None))?.is_none());
    assert_eq!(other.open()?.len(), 2, "gave back an unknown charge");
    let long_ago = Sent {
        ended_ms: Some(0),
        ..lost.clone()
    };
    let text = serde_json::to_vec(&[&long_ago, &killed])?;
    fs::write(dir.path().join("requests.json"), text)?;
    other.reconcile(&long_ago, |_| Ok(None))?;
    let today = left()?.today;
    assert_eq!((today.estimated_usd, today.unconfirmed_calls), (0.05, 1));
    for _ in 1..OPEN_MAX {
        send()?;
    }
    assert!(pace.send("any").is_err(), "unknown charges without end");
    Ok(())
}

fn daily_limit() -> Result<()> {
    let dir = tempdir()?;
    let limit = || Pace::acquire_in(dir.path(), None).map(|pace| pace.account_snapshot().day_usd);
    assert_eq!(limit()?, 5.0, "spends freely before anyone set a limit");
    for (text, expected) in [
        (r#"{"usd_per_day":72}"#, Some(72.0)),
        (r#"{"usd_per_day":0.5}"#, Some(0.5)),
        ("{}", Some(5.0)),
        (r#"{"usd_per_day":72.5}"#, None),
        (r#"{"usd_per_day":0.4}"#, None),
        (r#"{"usd_per_hour":1}"#, None),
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
    let ledger = dir.path().join("pace.json");
    let calls = Arc::new(AtomicUsize::new(0));
    let capacity = LostRefresh(calls.clone());
    let pace = Pace::acquire_in(dir.path(), Some(Box::new(capacity)))?;
    assert_eq!(pace.width(), 2);
    assert!(!pace.spare(now_ms()?));
    let at = now_ms()? + HOUR_MS;
    let mut charged = Account::new(at);
    charged.debit(Some(3.0), at);
    fs::write(&ledger, serde_json::to_vec(&charged)?)?;
    pace.finish()?;
    drop(pace);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    let inference = Pace::acquire_in(dir.path(), None)?;
    let saved = inference.account_snapshot();
    assert_eq!(saved.today.estimated_usd, 3.0);
    assert_eq!(saved.today.metered_calls, 1);
    assert!(saved.sandbox_resume_ms > at);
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
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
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
    assert!(matches!(result, Reply::Baseline(true)));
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
    assert_eq!(cause.event(), "fixture_unavailable");
    assert_eq!(runner.0, 2);
    assert!(!snapshot.path().join(RUNNER).try_exists()?);
    pace.finish()
}
