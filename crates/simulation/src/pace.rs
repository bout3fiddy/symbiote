mod capacity;
mod keys;
mod ledger;

pub(crate) use capacity::{Offer, fill, replay as replay_capacity, substitute_sandbox};
pub(crate) use ledger::{booked, pass};

use anyhow::Result;
use symbiote_core::pace::{Account, DAY_MS, HOUR_MS, Jar, Month, Refusal, USD_DAY};
use symbiote_core::request::{CALL_MS_MAX, Charge, Sent};
use symbiote_providers::boundless::{parse_ratelimit, refusal};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

pub fn replay() -> Result<()> {
    replenish()?;
    classify_refusal()?;
    settle_parallel()?;
    reserve_overnight()?;
    keep_limit();
    pace_month()?;
    ledger::kept_apart()?;
    keys::replay()?;
    ramp()
}

fn replenish() -> Result<()> {
    let mut account = Account::new(0);
    account.debit(Some(2.5), 0);
    assert!(account.hunt_wait_ms(0) == 0, "funded hunt blocked");
    account.debit(Some(0.25), 0);
    let mut restored: Account = serde_json::from_slice(&serde_json::to_vec(&account)?)?;
    let wake = 5 * 60_000;
    restored.advance(wake - 1);
    assert!(restored.resting);
    assert!(restored.hunt_wait_ms(wake - 1) > 0, "premature wake");
    restored.advance(wake);
    assert!(!restored.resting);
    assert!(restored.hunt_wait_ms(wake) == 0, "missed refill");
    restored.advance(0);
    assert!(close(restored.jar.left_usd, 0.5));
    assert!(restored.call_wait_ms(0) == wake, "clock rollback");
    restored.advance(HOUR_MS * 10);
    assert!(close(restored.jar.left_usd, 3.0), "unbounded refill");

    Ok(())
}

fn classify_refusal() -> Result<()> {
    let mut jar = Jar::new(0, 3.0);
    for charge in [2.95, 0.1, 0.1] {
        jar.spend(charge, 0, 3.0);
    }
    assert!(close(jar.cap_usd, 3.0));
    assert!(close(jar.left_usd, -0.15), "concurrent spend");
    jar.spend(0.2, 0, -0.15);
    assert!(close(jar.cap_usd, 3.15));
    assert!(close(jar.left_usd, -0.2), "missed capacity");
    let mut jar = Jar::new(0, 5.0);
    jar.spend(4.0, 0, 5.0);
    jar.refused(60, 0);
    assert!(close(jar.cap_usd, 4.0));
    assert!(close(jar.left_usd, -0.05), "refusal drift");
    let crowded = "You've reached your plan's limit of 8 requests at once - retry when one ends.";
    let rushed = "You're starting requests faster than your plan's 2 per second - retry soon.";
    let spent = "You've used your plan's $3 per hour. Need more? Get 24 requests at once.";
    for (seconds, limited, text, expected) in [
        (1, false, crowded, Refusal::Concurrency),
        (20, false, crowded, Refusal::Concurrency),
        (1, false, rushed, Refusal::Other),
        (20, false, rushed, Refusal::Other),
        (20, false, spent, Refusal::Allowance),
        (
            20,
            false,
            "The gateway is briefly at capacity",
            Refusal::Other,
        ),
        (20, true, "", Refusal::Concurrency),
        (20, false, "IN FLIGHT", Refusal::Concurrency),
        (20, false, "", Refusal::Allowance),
        (1, false, "", Refusal::Other),
        (0, false, "", Refusal::Other),
    ] {
        let read = refusal(seconds, limited, text);
        assert_eq!(read, expected, "misread {text:?} after {seconds} s");
    }
    let mut account = Account::new(0);
    account.refused(Refusal::Concurrency, 1, 0);
    assert!(account.hunt_wait_ms(0) == 1000);
    assert!(close(account.jar.left_usd, 3.0), "burst lost funds");
    account.refused(Refusal::Allowance, 12, 1000);
    assert!(close(account.jar.left_usd, -0.01));
    assert!(account.resting, "missed debt");

    Ok(())
}

fn settle_parallel() -> Result<()> {
    let mut concurrent = Account::new(0);
    let initial = concurrent;
    let mut requests = vec![];
    for _ in 0..initial.width() {
        requests.push(concurrent.send("a", "any", 0));
    }
    assert!(close(concurrent.today.reserved_usd(), 1.25), "sent unheld");
    for sent in requests.into_iter().rev() {
        concurrent.settle(&sent, &Charge::Answered(125_000_000), 0);
    }
    concurrent.ramp(initial, 0);
    assert!(concurrent.today.unconfirmed_calls == 0);
    assert!(concurrent.flights == 6);
    assert!(close(concurrent.jar.left_usd, 2.375), "double charge");
    concurrent.refused(Refusal::Concurrency, 1, 1);
    assert!(concurrent.width() == 3, "burst did not reduce parallelism");
    concurrent.refused(Refusal::Concurrency, 1, 2);
    assert!(
        concurrent.flights == 3,
        "cooldown failed to debounce concurrent 429"
    );
    let mut spent = Account::new(0);
    spent.debit(Some(3.0), 0);
    assert_eq!(spent.width(), 0, "unfunded run started");
    assert_eq!(spent.call_wait_ms(0), 0, "started run was stopped");

    Ok(())
}

fn reserve_overnight() -> Result<()> {
    let mut held = Account::new(DAY_MS);
    let sent = held.send("a", "any", DAY_MS);
    let mut held: Account = serde_json::from_slice(&serde_json::to_vec(&held)?)?;
    assert!(close(held.today.reserved_usd(), 0.25));
    assert!(held.today.metered_calls == 0, "lost reservation");
    held.today.estimated_usd = USD_DAY - 0.25;
    held.advance(DAY_MS - 1);
    assert!(held.hunt_wait_ms(DAY_MS) == DAY_MS, "daily overspend");
    held.advance(DAY_MS * 2);
    assert!(held.hunt_wait_ms(DAY_MS * 2) == 0);
    assert!(close(held.today.estimated_usd, 0.0), "missed UTC reset");
    assert!(
        close(held.today.reserved_usd(), 0.25),
        "midnight paid a debt"
    );
    let over_ms = DAY_MS + CALL_MS_MAX;
    for (list, over_ms) in [(Some(&[][..]), over_ms), (None, over_ms + DAY_MS)] {
        let early = sent.reconcile(list, &[], over_ms - 1);
        assert_eq!(early, None, "gave up a charge");
        let late = sent.reconcile(list, &[], over_ms);
        assert_eq!(late, Some(Charge::Unknown), "held it for ever");
    }
    held.settle(&sent, &Charge::Unknown, DAY_MS * 2);
    assert_eq!(held.today.unconfirmed_calls, 0);
    assert!(close(held.today.estimated_usd, 0.25), "gave the hold back");
    held.jar.cap_usd = 13.0;
    assert!(!held.valid(), "accepted invalid cap");

    Ok(())
}

fn keep_limit() {
    let mut account = Account::new(DAY_MS);
    account.day_usd = 5.0;
    for (spent, runs, call) in [
        (0.0, 5, true),
        (3.9, 2, true),
        (4.5, 1, true),
        (4.6, 0, true),
        (4.8, 0, false),
        (9.0, 0, false),
    ] {
        account.today.estimated_usd = spent;
        account.advance(DAY_MS);
        assert_eq!(account.width(), runs, "wrong width after ${spent}");
        assert_eq!(account.call_wait_ms(DAY_MS) == 0, call, "after ${spent}");
        let wait = if runs == 0 { DAY_MS } else { 0 };
        assert_eq!(account.hunt_wait_ms(DAY_MS), wait, "after ${spent}");
    }
    account.advance(DAY_MS * 2);
    assert_eq!(account.width(), 5, "limit outlived its day");
    for (day_usd, hour_usd) in [(5.0, 3.0), (72.0, 3.0), (180.0, 7.5), (240.0, 10.0)] {
        let mut account = Account::new(0);
        account.limit(day_usd);
        assert!(account.valid(), "refused ${day_usd} a day");
        account.debit(Some(3.0), 0);
        account.advance(HOUR_MS);
        assert!(close(account.jar.left_usd, hour_usd), "${day_usd} a day");
        account.jar.cap_usd = hour_usd * 4.0 + 1.0;
        assert!(!account.valid(), "holds more than four hours");
        account.limit(5.0);
        assert!(account.valid(), "kept a cap the limit no longer allows");
    }
    account.day_usd = 240.5;
    assert!(!account.valid(), "accepted an unpaid limit");
}

fn pace_month() -> Result<()> {
    let mut month = Month {
        hours: 558.0,
        left: 281.0,
        start_ms: 0,
        end_ms: 31 * DAY_MS,
    };
    let mid = month.end_ms / 2;
    assert!(close(month.spare(mid), 2.0));
    assert!(month.nap_ms(mid, 500).is_none(), "blocked spare hours");
    month.left = 279.0;
    assert!(month.nap_ms(mid, 0) == Some(58 * 60_000), "wrong fallback");
    month.left = 186.0;
    assert!(month.nap_ms(mid, 500) == Some(1000), "missed slowdown");
    let mut behind = Account::new(mid);
    behind.finish(month, mid);
    let delay = behind.hunt_wait_ms(mid);
    assert!(delay == 116 * 60_000, "wrong budget wait");
    behind.advance(mid + delay);
    assert!(behind.hunt_wait_ms(mid + delay) == 0, "endless budget wait");
    month.left = 0.0;
    assert!(month.nap_ms(mid, 1) == Some(mid), "spent exhausted plan");

    Ok(())
}

fn ramp() -> Result<()> {
    let hints = parse_ratelimit(
        Some("\"requests\";q=20;w=60, \"concurrency\";q=3"),
        Some("\"requests\";r=1;t=12, \"concurrency\";r=0;t=4"),
    );
    assert!(hints.concurrency_cap == Some(3));
    assert!(hints.min_remaining == Some(0));
    assert!(hints.reset_secs == Some(12));
    assert!(
        hints.window_exhausted,
        "ratelimit header parse mismatch: {hints:?}"
    );
    let mut capped = Account::new(0);
    capped.observe_limits(hints, 0);
    assert!(capped.flights == 3);
    assert!(capped.call_wait_ms(0) == 12_000);
    assert!(
        close(capped.jar.left_usd, 3.0),
        "ratelimit observation failed"
    );
    let mut live = Account::new(0);
    let mut base = live;
    for _ in 0..5 {
        live.debit(Some(0.05), 0);
    }
    assert!(live.ramp_progress(base, 0));
    assert!(live.flights == 6, "first live ramp failed");
    base = live;
    for _ in 0..6 {
        live.debit(Some(0.05), 1000);
    }
    assert!(live.ramp_progress(base, 1000));
    assert!(live.flights == 7, "second live ramp failed");

    Ok(())
}
#[derive(Debug, Default, serde::Serialize)]
pub struct MonthReport {
    pub days: u64,
    pub admitted: u32,
    pub deferred: u32,
    pub unconfirmed: u32,
    pub refusals: u32,
}

pub fn simulate_month(seed: u64) -> Result<MonthReport> {
    let mut stream = super::Stream(seed);
    let mut account = Account::new(0);
    let limit = [USD_DAY, 20.0, 5.0][(seed % 3) as usize];
    account.day_usd = limit;
    let mut plan = Month {
        hours: 558.0,
        left: 558.0,
        start_ms: 0,
        end_ms: 31 * DAY_MS,
    };
    let mut report = MonthReport {
        days: 31,
        ..Default::default()
    };
    let mut now = 0;
    let mut open = vec![];
    let slot_ms = 60_000;
    for _ in 0..plan.end_ms / slot_ms {
        if now >= plan.end_ms {
            break;
        }
        account.advance(now);
        for sent in open.extract_if(.., |sent: &mut Sent| now >= sent.closes_ms) {
            let is_listed = stream.next().is_multiple_of(2);
            let charge = [Charge::Unknown, Charge::Answered(200_000_000)];
            account.settle(&sent, &charge[usize::from(is_listed)], now);
        }
        assert_eq!(account.today.unconfirmed_calls as usize, open.len());
        let wait = account.hunt_wait_ms(now);
        if wait > 0 {
            report.deferred += 1;
            now += wait.max(slot_ms);
            continue;
        }
        assert!(account.jar.left_usd >= 0.5);
        assert!(account.valid(), "unfunded round");
        let duration = (1 + stream.next() % 9) * slot_ms;
        if plan.left * (HOUR_MS as f64) < duration as f64 {
            break;
        }
        report.admitted += 1;
        plan.left -= duration as f64 / HOUR_MS as f64;

        let before = account.today.estimated_usd + account.today.reserved_usd();
        let charged = transaction(&mut stream, (&mut account, &mut open), &mut report, now);
        let after = account.today.estimated_usd + account.today.reserved_usd();
        assert!(after <= limit, "spent more than the day allows");
        assert!(close(before + charged, after), "daily accounting drift");
        now += duration;
        account.finish(plan, now);
        if stream.next().is_multiple_of(3) {
            account = serde_json::from_slice(&serde_json::to_vec(&account)?)?;
            account.day_usd = limit;
        }
        assert!(account.valid());
        assert!(plan.left >= 0.0, "invalid state after restart");
    }
    assert!(report.admitted > 0);
    assert!(report.deferred > 0, "missing scheduling transitions");
    Ok(report)
}

fn transaction(
    stream: &mut super::Stream,
    (account, open): (&mut Account, &mut Vec<Sent>),
    report: &mut MonthReport,
    now: u64,
) -> f64 {
    match stream.next() % 32 {
        0 => {
            account.refused(Refusal::Allowance, 60, now);
            report.refusals += 1;
            0.0
        }
        1 => {
            open.push(account.send("a", "any", now));
            report.unconfirmed += 1;
            0.25
        }
        _ => {
            let usd = (1 + stream.next() % 250) as f64 / 1000.0;
            account.debit(Some(usd), now);
            usd
        }
    }
}
