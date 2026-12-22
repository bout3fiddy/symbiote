use anyhow::{Result, ensure};
use symbiote_core::pace::{
    Account, DAY_MS, HOUR_MS, Jar, Month, Refusal, USD_DAY, parse_ratelimit, refusal,
};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

pub fn replay() -> Result<()> {
    let mut account = Account::new(0);
    account.debit(Some(2.75), 0);
    ensure!(account.hunt_wait_ms(0) == 0, "funded hunt blocked");
    account.debit(Some(0.25), 0);
    let mut restored: Account = serde_json::from_slice(&serde_json::to_vec(&account)?)?;
    let wake = 48 * 60_000;
    restored.advance(wake - 1);
    ensure!(
        restored.resting && restored.hunt_wait_ms(wake - 1) > 0,
        "premature wake"
    );
    restored.advance(wake);
    ensure!(
        !restored.resting && restored.hunt_wait_ms(wake) == 0,
        "missed refill"
    );
    restored.advance(0);
    ensure!(
        close(restored.jar.left_usd, 2.4) && restored.call_wait_ms(0) == wake,
        "clock rollback"
    );
    restored.advance(HOUR_MS * 10);
    ensure!(close(restored.jar.left_usd, 3.0), "unbounded refill");

    let mut jar = Jar::new(0, 3.0);
    for charge in [2.95, 0.1, 0.1] {
        jar.spend(charge, 0, 3.0);
    }
    ensure!(
        close(jar.cap_usd, 3.0) && close(jar.left_usd, -0.15),
        "concurrent spend"
    );
    jar.spend(0.2, 0, -0.15);
    ensure!(
        close(jar.cap_usd, 3.15) && close(jar.left_usd, -0.2),
        "missed capacity"
    );
    let mut jar = Jar::new(0, 5.0);
    jar.spend(4.0, 0, 5.0);
    jar.refused(60, 0);
    ensure!(
        close(jar.cap_usd, 4.0) && close(jar.left_usd, -0.05),
        "refusal drift"
    );
    for (seconds, limited, text, left, expected) in [
        (1, false, "capacity", 0.51, Refusal::Concurrency),
        (1, false, "capacity", 0.5, Refusal::Allowance),
        (20, true, "", 3.0, Refusal::Concurrency),
        (20, false, "IN FLIGHT", 3.0, Refusal::Concurrency),
        (0, false, "", 0.0, Refusal::Other),
    ] {
        ensure!(
            refusal(seconds, limited, text, left) == expected,
            "wrong refusal"
        );
    }
    let mut account = Account::new(0);
    account.refused(Refusal::Concurrency, 1, 0);
    ensure!(
        account.hunt_wait_ms(0) == 1000 && close(account.jar.left_usd, 3.0),
        "burst lost funds"
    );
    account.refused(Refusal::Allowance, 12, 1000);
    ensure!(
        close(account.jar.left_usd, -0.01) && account.resting,
        "missed debt"
    );

    let mut concurrent = Account::new(0);
    let initial = concurrent;
    let mut requests = vec![];
    for _ in 0..initial.width() {
        requests.push(concurrent);
        concurrent.debit(None, 0);
    }
    for sent in requests.into_iter().rev() {
        concurrent.release(&sent, 0);
        concurrent.debit(Some(0.125), 0);
    }
    concurrent.ramp(initial, 0);
    ensure!(
        concurrent.today.unconfirmed_calls == 0
            && concurrent.flights == 6
            && close(concurrent.jar.left_usd, 2.375),
        "double charge"
    );
    concurrent.refused(Refusal::Concurrency, 1, 1);
    ensure!(concurrent.width() == 3, "burst did not reduce parallelism");
    concurrent.refused(Refusal::Concurrency, 1, 2);
    ensure!(
        concurrent.flights == 3,
        "cooldown failed to debounce concurrent 429"
    );
    let mut rest_check = Account::new(0);
    rest_check.debit(Some(3.0), 0);
    ensure!(
        rest_check.resting && !rest_check.allow_call(false) && rest_check.allow_call(true),
        "follow-up calls must not abort on resting"
    );
    let mut held = Account::new(DAY_MS);
    held.debit(None, DAY_MS);
    let mut held: Account = serde_json::from_slice(&serde_json::to_vec(&held)?)?;
    ensure!(
        close(held.today.reserved_usd(), 0.25) && held.today.metered_calls == 0,
        "lost reservation"
    );
    held.today.estimated_usd = USD_DAY - 0.25;
    held.advance(DAY_MS - 1);
    ensure!(held.hunt_wait_ms(DAY_MS) == DAY_MS, "daily overspend");
    held.advance(DAY_MS * 2);
    ensure!(
        held.hunt_wait_ms(DAY_MS * 2) == 0 && held.today.unconfirmed_calls == 0,
        "missed UTC reset"
    );
    held.jar.cap_usd = 13.0;
    ensure!(!held.valid(), "accepted invalid cap");

    let mut month = Month {
        hours: 558.0,
        left: 281.0,
        start_ms: 0,
        end_ms: 31 * DAY_MS,
    };
    let mid = month.end_ms / 2;
    ensure!(
        close(month.spare(mid), 2.0) && month.nap_ms(mid, 500).is_none(),
        "blocked spare hours"
    );
    month.left = 279.0;
    ensure!(month.nap_ms(mid, 0) == Some(58 * 60_000), "wrong fallback");
    month.left = 186.0;
    ensure!(month.nap_ms(mid, 500) == Some(1000), "missed slowdown");
    let mut behind = Account::new(mid);
    behind.finish(month, mid);
    let delay = behind.hunt_wait_ms(mid);
    ensure!(delay == 116 * 60_000, "wrong budget wait");
    behind.advance(mid + delay);
    ensure!(behind.hunt_wait_ms(mid + delay) == 0, "endless budget wait");
    month.left = 0.0;
    ensure!(month.nap_ms(mid, 1) == Some(mid), "spent exhausted plan");
    let hints = parse_ratelimit(
        Some("\"requests\";q=20;w=60, \"concurrency\";q=3"),
        Some("\"requests\";r=1;t=12, \"concurrency\";r=0;t=4"),
    );
    ensure!(
        hints.concurrency_cap == Some(3)
            && hints.min_remaining == Some(0)
            && hints.reset_secs == Some(12)
            && hints.window_exhausted,
        "ratelimit header parse mismatch: {hints:?}"
    );
    let mut capped = Account::new(0);
    capped.observe_limits(hints, 0);
    ensure!(
        capped.flights == 3 && capped.call_wait_ms(0) == 12_000 && close(capped.jar.left_usd, 3.0),
        "ratelimit observation failed"
    );
    let mut live = Account::new(0);
    let mut base = live;
    for _ in 0..5 {
        live.debit(Some(0.05), 0);
    }
    ensure!(
        live.ramp_progress(base, 0) && live.flights == 6,
        "first live ramp failed"
    );
    base = live;
    for _ in 0..6 {
        live.debit(Some(0.05), 1000);
    }
    ensure!(
        live.ramp_progress(base, 1000) && live.flights == 7,
        "second live ramp failed"
    );
    Ok(())
}

#[derive(Debug, serde::Serialize)]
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
    let mut plan = Month {
        hours: 558.0,
        left: 558.0,
        start_ms: 0,
        end_ms: 31 * DAY_MS,
    };
    let mut report = MonthReport {
        days: 31,
        admitted: 0,
        deferred: 0,
        unconfirmed: 0,
        refusals: 0,
    };
    let mut now = 0;
    let mut day = 0;
    let mut charged = 0.0;
    let slot_ms = 60_000;
    for _ in 0..plan.end_ms / slot_ms {
        if now >= plan.end_ms {
            break;
        }
        account.advance(now);
        if now / DAY_MS != day {
            day = now / DAY_MS;
            charged = 0.0;
        }
        let wait = account.hunt_wait_ms(now);
        if wait > 0 {
            report.deferred += 1;
            now += wait.max(slot_ms);
            continue;
        }
        ensure!(
            account.jar.left_usd >= 0.25 && account.valid(),
            "unfunded round"
        );
        let duration = (1 + stream.next() % 9) * slot_ms;
        if plan.left * (HOUR_MS as f64) < duration as f64 {
            break;
        }
        report.admitted += 1;
        plan.left -= duration as f64 / HOUR_MS as f64;
        match stream.next() % 32 {
            0 => {
                account.refused(Refusal::Allowance, 60, now);
                report.refusals += 1;
            }
            1 => {
                account.debit(None, now);
                charged += 0.25;
                report.unconfirmed += 1;
            }
            _ => {
                let usd = (1 + stream.next() % 250) as f64 / 1000.0;
                account.debit(Some(usd), now);
                charged += usd;
            }
        }
        ensure!(
            charged <= USD_DAY
                && close(
                    charged,
                    account.today.estimated_usd + account.today.reserved_usd()
                ),
            "daily accounting drift"
        );
        now += duration;
        account.finish(plan, now);
        if stream.next().is_multiple_of(3) {
            account = serde_json::from_slice(&serde_json::to_vec(&account)?)?;
        }
        ensure!(
            account.valid() && plan.left >= 0.0,
            "invalid state after restart"
        );
    }
    ensure!(
        report.admitted > 0 && report.deferred > 0,
        "missing scheduling transitions"
    );
    Ok(report)
}
