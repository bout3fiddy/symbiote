use super::ledger::{origin, pass};
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;
use symbiote_core::pace::{HOUR_MS, Refusal};
use symbiote_core::request::{Charge, Sent};
use symbiote_engine::process::MODEL_KEY;
use symbiote_providers::budget::Pace;
use tempfile::tempdir;

const OTHER: &str = "BOUNDLESS_API_KEY_2";
const BOTH: &str = r#"{"BOUNDLESS_API_KEY":{"usd_per_day":72,"requests_at_once":2},
    "BOUNDLESS_API_KEY_2":{"usd_per_day":180,"requests_at_once":6}}"#;

pub(super) fn replay() -> Result<()> {
    fill_evenly()?;
    pass_on()?;
    run_dry()?;
    taken_out()
}

fn both(home: &Path) -> Result<Pace> {
    fs::write(home.join("budget.json"), BOTH)?;
    let pace = Pace::acquire_in(home, None)?;
    let known = pace.accounts();
    assert!(known.keys().eq([MODEL_KEY, OTHER]));
    assert_eq!(
        known[OTHER].jar.hour_usd, 7.5,
        "paced like the smaller plan"
    );
    Ok(pace)
}

fn send(pace: &Pace, run: u64) -> Result<Sent> {
    assert!(run > 0);
    let sent = pace.send("any", Some(&origin("a", run)))?;
    let sent = sent.ok().context("held back")?;
    assert!(sent.charge.is_none());
    Ok(sent)
}

fn fill_evenly() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let sent = (1..=8).map(|run| send(&pace, run));
    let sent = sent.collect::<Result<Vec<_>>>()?;
    let on = |key: &str, first: usize| sent[..first].iter().filter(|s| s.key == key).count();
    assert_eq!((on(MODEL_KEY, 4), on(OTHER, 4)), (1, 3), "one key overfull");
    assert_eq!((on(MODEL_KEY, 8), on(OTHER, 8)), (2, 6));
    let held = pace.send("any", Some(&origin("a", 9)))?.err();
    assert_eq!(held, Some(1_000), "a ninth request in the air");
    let first = sent.iter().find(|s| s.key == MODEL_KEY);
    let first = first.context("an idle key")?;
    pace.settle(first, &Charge::Answered(10_000_000))?;
    let last = sent.iter().rfind(|s| s.key == OTHER);
    let last = last.context("an idle key")?;
    pace.settle(last, &Charge::Answered(20_000_000))?;
    let next = send(&pace, last.id)?;
    assert_eq!(next.key, OTHER, "a conversation left its key");
    let next = send(&pace, 9)?;
    assert_eq!(next.key, MODEL_KEY);
    let now = Pace::acquire_in(dir.path(), None)?;
    let spent = [MODEL_KEY, OTHER].map(|key| now.accounts()[key].today.estimated_usd);
    assert_eq!(spent, [0.01, 0.02], "one key pays for the other");
    Ok(())
}

fn pass_on() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let own = send(&pace, 1)?;
    pace.refused(&own, Refusal::Other, 600)?;
    let next = send(&pace, 1)?;
    assert_ne!(next.key, own.key, "asked a closed key again");
    pace.settle(&next, &Charge::Answered(0))?;
    let next = send(&pace, 1)?;
    assert_ne!(next.key, own.key);
    let wait_ms = pace.refused(&next, Refusal::Allowance, 60)?;
    assert!((59_000..=60_000).contains(&wait_ms), "waits {wait_ms} ms");
    let held = pace.send("any", Some(&origin("a", 1)))?.err();
    assert!(held.is_some_and(|ms| ms <= 60_000), "waits for the longer");
    Ok(())
}

fn run_dry() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let own = send(&pace, 1)?;
    pace.settle(&own, &Charge::Answered(200_000_000_000))?;
    let now = Pace::acquire_in(dir.path(), None)?;
    assert_eq!(now.wait_ms, 0, "one empty key stops the other");
    for run in 1..3 {
        let next = send(&now, run)?;
        assert_ne!(next.key, own.key, "spent more than its day allows");
    }
    Ok(())
}

fn taken_out() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let sent = (1..=4).map(|run| send(&pace, run));
    let sent = sent.collect::<Result<Vec<_>>>()?;
    fs::write(dir.path().join("budget.json"), "{}")?;
    pass(dir.path(), HOUR_MS)?;
    assert_eq!(pace.due()?.len(), sent.len(), "forgot a request");
    for sent in &sent {
        pace.settle(sent, &Charge::Unknown)?;
    }
    let now = Pace::acquire_in(dir.path(), None)?;
    assert!(now.accounts().keys().eq([MODEL_KEY]));
    assert_eq!(now.accounts()[MODEL_KEY].today.unconfirmed_calls, 0);
    Ok(())
}
