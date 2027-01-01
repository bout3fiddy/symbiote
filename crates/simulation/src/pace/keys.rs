use super::close;
use super::ledger::{origin, pass};
use anyhow::{Context, Result};
use serde_json::json;
use std::fs;
use std::path::Path;
use symbiote_core::pace::{Account, HOUR_MS, RateHints, Refusal, Supply};
use symbiote_core::request::{Charge, Sent};
use symbiote_engine::process::MODEL_KEY;
use symbiote_providers::budget::{Pace, store};
use tempfile::tempdir;

const OTHER: &str = "BOUNDLESS_API_KEY_2";
pub(super) const BOTH: [(u32, Option<u32>); 2] = [(2, Some(72)), (6, Some(180))];
const WIDE: [(u32, Option<u32>); 2] = [(8, Some(72)), (24, Some(180))];

pub(super) fn write_plans(home: &Path, plans: [(u32, Option<u32>); 2]) -> Result<()> {
    let mut limits = json!({});
    for (key, (flights, daily)) in [MODEL_KEY, OTHER].into_iter().zip(plans) {
        assert!(flights > 0);
        limits[key] = json!({"requests_at_once": flights});
        if let Some(usd) = daily {
            limits[key]["usd_per_day"] = json!(usd);
        }
    }
    assert_ne!(MODEL_KEY, OTHER);
    fs::write(home.join("budget.json"), limits.to_string())?;
    Ok(())
}

pub(super) fn replay() -> Result<()> {
    independent_limits()?;
    fill_evenly()?;
    keep_places()?;
    stay_on()?;
    pass_on()?;
    reopened()?;
    single_probe()?;
    simultaneous_probes()?;
    run_dry()?;
    read_alike()?;
    taken_out()
}

fn both(home: &Path) -> Result<Pace> {
    write_plans(home, BOTH)?;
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

fn independent_limits() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let marker = |key| home.join(format!("provider-paced-{key}"));
    fs::write(marker(MODEL_KEY), "")?;
    let pace = both(home)?;
    assert!(pace.accounts()[MODEL_KEY].provider_paced);
    assert!(!pace.accounts()[OTHER].provider_paced);
    fs::write(marker(OTHER), "")?;
    let pace = both(home)?;
    let first = send(&pace, 1)?;
    let next = send(&pace, 2)?;
    assert_ne!(first.key, next.key);
    assert_eq!(pace.refused(&first, Refusal::Allowance, 90)?, 0);
    let fallback = send(&pace, 3)?;
    assert_eq!(fallback.key, next.key);
    pace.settle(&next, &Charge::Answered(1))?;
    pace.settle(&fallback, &Charge::Answered(1))?;
    Ok(())
}

fn provider_supply() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    write_plans(home, WIDE)?;
    let fixed = Pace::at(home, HOUR_MS)?;
    assert_eq!(fixed.supply(|_| true)?.inference_starts, 32);
    let sql = "UPDATE account SET record =
        json_set(record, '$.jar.left_usd', 0.0, '$.today.estimated_usd', ?1) WHERE key = ?2";
    for (key, usd) in [(MODEL_KEY, 72.0), (OTHER, 180.0)] {
        let opened = fixed.reserve("first", None, None, |one| one == key)?;
        let opened = opened.ok().context("missing opening place")?;
        fixed.settle(&opened, &Charge::Refused)?;
        let changed = store(home).change(|db| Ok(db.execute(sql, (usd, key))?))?;
        assert_eq!(changed, 1);
    }
    assert_eq!(fixed.supply(|_| true)?, Supply::default());
    for key in [MODEL_KEY, OTHER] {
        fs::write(home.join(format!("provider-paced-{key}")), "")?;
    }
    let pace = Pace::at(home, HOUR_MS)?;
    let small = |key: &str| key == MODEL_KEY;
    let large = |key: &str| key == OTHER;
    for (key, places) in [(MODEL_KEY, 8), (OTHER, 24)] {
        let account = pace.accounts()[key];
        assert_eq!(account.jar.left_usd, 0.0);
        assert_eq!(account.day_left_usd(), 0.0);
        assert_eq!(account.supply(HOUR_MS, 0, 0).worker_ceiling, places);
    }
    let mut sent = Vec::with_capacity(32);
    for index in 0..32 {
        let model = ["first", "second"][index % 2];
        assert_eq!(pace.supply(|_| true)?.inference_starts, 32 - index);
        let next = pace.reserve(model, None, None, |_| true)?;
        sent.push(next.ok().context("lost shared place")?);
        let on = |key: &str| sent.iter().filter(|one| one.key == key).count();
        assert_eq!(pace.supply(small)?.inference_starts, 8 - on(MODEL_KEY));
        assert_eq!(pace.supply(large)?.inference_starts, 24 - on(OTHER));
    }
    assert_eq!(pace.supply(|_| true)?, Supply::default());
    assert!(pace.reserve("third", None, None, |_| true)?.is_err());
    let first = sent.iter().find(|one| one.key == MODEL_KEY);
    let first = first.context("missing small place")?;
    pace.refused(first, Refusal::Allowance, 17)?;
    assert_eq!(pace.supply(|_| true)?, Supply::default());
    let early = Pace::at(home, HOUR_MS + 16_999)?;
    assert_eq!(early.supply(|_| true)?, Supply::default());
    let resumed = Pace::at(home, HOUR_MS + 17_000)?;
    assert_eq!(resumed.supply(|_| true)?.inference_starts, 1);
    assert_eq!(resumed.supply(small)?.inference_starts, 1);
    assert_eq!(resumed.accounts()[OTHER].today.reserved_usd(), 6.0);
    Ok(())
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

fn keep_places() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let widths = || -> Result<[u32; 2]> {
        let now = Pace::acquire_in(dir.path(), None)?;
        Ok([MODEL_KEY, OTHER].map(|key| now.accounts()[key].flights))
    };
    assert_eq!(widths()?, [2, 6], "other places than the plans allow");
    let sent = (1..=8).map(|run| send(&pace, run));
    for sent in sent.collect::<Result<Vec<_>>>()? {
        pace.refused(&sent, Refusal::Concurrency, 60)?;
        assert_eq!(widths()?, [2, 6], "a refusal closed places");
    }
    let held = pace.send("any", Some(&origin("a", 9)))?.err();
    assert!(held.is_some_and(|ms| ms <= 60_000), "asked again at once");
    Ok(())
}

fn stay_on() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let sent = (1..=8).map(|run| send(&pace, run));
    let sent = sent.collect::<Result<Vec<_>>>()?;
    let on = |key: &str| sent.iter().filter(|s| s.key == key).collect::<Vec<_>>();
    let (small, large) = (on(MODEL_KEY), on(OTHER));
    pace.settle(small[0], &Charge::Answered(10_000_000))?;
    let own = send(&pace, 9)?;
    assert_eq!(own.key, MODEL_KEY);
    pace.settle(large[0], &Charge::Answered(10_000_000))?;
    let talk = origin("a", small[0].id);
    let moved = pace
        .stay("any", Some(&talk))?
        .ok()
        .context("waited on a busy key")?;
    assert_eq!(moved.key, OTHER);
    pace.settle(&moved, &Charge::Answered(0))?;
    let other = pace.stay("another", Some(&talk))?.ok();
    let other = other.context("a new conversation was held back")?;
    assert_eq!(other.key, OTHER, "waits for a key it never used");
    pace.settle(&other, &Charge::Answered(0))?;
    let moved = send(&pace, talk.run)?;
    assert_eq!(moved.key, OTHER, "waits for ever");
    pace.settle(&own, &Charge::Answered(0))?;
    pace.settle(small[1], &Charge::Answered(0))?;
    pace.refused(large[1], Refusal::Other, 600)?;
    let next = pace.stay("any", Some(&talk))?.ok();
    let next = next.context("waits for a closed key")?;
    assert_eq!(next.key, MODEL_KEY);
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

fn simultaneous_probes() -> Result<()> {
    let dir = tempdir()?;
    write_plans(dir.path(), WIDE)?;
    let at = |ms| Pace::at(dir.path(), HOUR_MS + ms);
    let send_to = |ms, key: &str| at(ms)?.reserve("any", None, None, |one| one == key);
    for key in [MODEL_KEY, OTHER] {
        let sent = send_to(0, key)?.ok().context("missing request")?;
        at(0)?.refused(&sent, Refusal::Concurrency, 1)?;
    }
    for key in [MODEL_KEY, OTHER] {
        assert!(send_to(1000, key)?.is_ok());
        assert_eq!(send_to(1001, key)?.unwrap_err(), 499);
    }
    let quota = send_to(1500, OTHER)?
        .ok()
        .context("missing quota response")?;
    let hints = RateHints {
        min_remaining: Some(1),
        reset_secs: Some(2),
        window_exhausted: false,
    };
    at(1500)?.observe_limits(&quota, hints)?;
    assert_eq!(send_to(3499, OTHER)?.unwrap_err(), 1);
    assert!(send_to(3500, OTHER)?.is_ok());
    assert!(send_to(3500, OTHER)?.is_ok());
    Ok(())
}

fn single_probe() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    write_plans(home, WIDE)?;
    for key in [MODEL_KEY, OTHER] {
        fs::write(home.join(format!("provider-paced-{key}")), "")?;
    }
    let at = |ms| Pace::at(home, HOUR_MS + ms);
    let primary = |ms| at(ms)?.reserve("any", None, None, |key| key == MODEL_KEY);
    let late = primary(0)?.ok().context("missing earlier request")?;
    let denied = primary(0)?.ok().context("missing first refusal")?;
    at(0)?.refused(&denied, Refusal::Allowance, 17)?;
    assert_eq!(primary(16_999)?.unwrap_err(), 1);
    let probe = primary(17_000)?.ok().context("missing probe")?;
    for _ in 0..8 {
        assert_eq!(primary(17_000)?.unwrap_err(), 500);
    }
    let other = at(17_010)?
        .send("any", None)?
        .ok()
        .context("held both keys")?;
    assert_eq!(other.key, OTHER);
    at(17_020)?.settle(&late, &Charge::Answered(0))?;
    assert_eq!(primary(17_020)?.unwrap_err(), 480);
    at(17_300)?.refused(&probe, Refusal::Allowance, 3)?;
    assert_eq!(primary(17_500)?.unwrap_err(), 2800);
    assert_eq!(primary(20_299)?.unwrap_err(), 1);
    let next = primary(20_300)?.ok().context("missing second probe")?;
    assert_eq!(primary(20_799)?.unwrap_err(), 1);
    let wide = primary(20_800)?.ok().context("probe stalled")?;
    let more = primary(20_800)?.ok().context("width not restored")?;
    at(20_801)?.refused(&more, Refusal::Concurrency, 1)?;
    at(20_802)?.settle(&next, &Charge::Answered(0))?;
    assert_eq!(primary(20_802)?.unwrap_err(), 999);
    let fast = primary(21_801)?.ok().context("missing fast probe")?;
    at(21_850)?.settle(&fast, &Charge::Answered(0))?;
    assert!(primary(21_850)?.is_ok());
    assert!(primary(21_850)?.is_ok());
    at(21_850)?.settle(&wide, &Charge::Answered(0))?;
    at(21_850)?.settle(&other, &Charge::Answered(0))?;
    Ok(())
}

fn reopened() -> Result<()> {
    let dir = tempdir()?;
    let pace = both(dir.path())?;
    let sent = (1..=6).map(|run| send(&pace, run));
    let sent = sent.collect::<Result<Vec<_>>>()?;
    let own: Vec<_> = sent.iter().filter(|sent| sent.key == OTHER).collect();
    pace.refused(own[0], Refusal::Other, 600)?;
    pace.refused(own[1], Refusal::Other, 1)?;
    let wait_ms =
        |pace: &Pace| pace.accounts()[OTHER].inference_wait_ms(pace.accounts()[OTHER].jar.at_ms);
    let now = Pace::acquire_in(dir.path(), None)?;
    assert!(
        wait_ms(&now) > 590_000,
        "a later refusal opened a closed key"
    );
    let sql = "UPDATE account SET record = json_set(record, '$.retry_ms', 0)";
    assert_eq!(store(dir.path()).change(|db| Ok(db.execute(sql, ())?))?, 2);
    assert_eq!(wait_ms(&Pace::acquire_in(dir.path(), None)?), 0);
    let first = sent.iter().find(|sent| sent.key == MODEL_KEY);
    pace.settle(first.context("an idle key")?, &Charge::Answered(0))?;
    let next = send(&pace, u64::from(own[0].id == 1) + 1)?;
    assert_eq!(next.key, MODEL_KEY, "went back to the key that refused");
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

fn read_alike() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let kept = || -> Result<Account> {
        let kept: Vec<Account> = store(dir.path()).read("SELECT record FROM account", ())?;
        kept.into_iter().next().context("no record")
    };
    let known = || -> Result<f64> {
        let now = Pace::acquire_in(dir.path(), None)?;
        Ok(now.accounts()[MODEL_KEY].jar.left_usd)
    };
    let (early, refused) = (send(&pace, 1)?, send(&pace, 2)?);
    assert!(close(kept()?.jar.left_usd, 2.5), "the record forgot a hold");
    assert!(close(known()?, 3.0), "counted a hold as spent");
    pace.refused(&refused, Refusal::Allowance, 60)?;
    let forgiven = -0.05..0.0;
    assert!(forgiven.contains(&kept()?.jar.left_usd), "held twice");
    assert!(forgiven.contains(&known()?), "gave a forgiven hold back");
    let mut other = kept()?;
    other.debit(0.05, other.jar.at_ms + 120_000);
    assert_eq!(other.jar.cap_usd, 3.0, "learned a cap from a hold");
    let sql = "UPDATE account SET record = json_set(record, '$.retry_ms', 0)";
    assert_eq!(store(dir.path()).change(|db| Ok(db.execute(sql, ())?))?, 1);
    let late = send(&pace, 3)?;
    assert!((-0.3..-0.25).contains(&kept()?.jar.left_usd), "a new hold");
    assert!(forgiven.contains(&known()?));
    pace.refused(&late, Refusal::Concurrency, 1)?;
    assert!((-0.3..-0.25).contains(&kept()?.jar.left_usd), "an old hold");
    assert!(forgiven.contains(&known()?));
    pace.settle(&early, &Charge::Refused)?;
    assert!(forgiven.contains(&kept()?.jar.left_usd), "a hold is left");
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
        pace.settle(sent, &Charge::Answered(10_000_000))?;
    }
    let now = Pace::acquire_in(dir.path(), None)?;
    assert!(now.accounts().keys().eq([MODEL_KEY]));
    let again = both(dir.path())?;
    for (key, usd) in [(MODEL_KEY, 0.01), (OTHER, 0.03)] {
        let today = again.accounts()[key].today;
        assert_eq!(today.unconfirmed_calls, 0);
        assert!(close(today.estimated_usd, usd), "{key} forgot {today:?}");
    }
    Ok(())
}

pub(super) fn supply() -> Result<()> {
    provider_supply()?;
    let dir = tempdir()?;
    let home = dir.path();
    write_plans(home, BOTH)?;
    let pace = Pace::at(home, HOUR_MS)?;
    assert_eq!(pace.supply(|_| false)?, Supply::default());
    let models = ["first", "second"];
    let small = |key: &str| key == MODEL_KEY;
    let large = |key: &str| key == OTHER;
    let mut sent = Vec::with_capacity(8);
    for one in 0..=2 {
        for two in 0..=6 {
            let all = pace.supply(|key| small(key) || large(key))?;
            assert_eq!(all.inference_starts, 8 - one - two);
            assert_eq!(all.sandbox_starts, 0);
            assert_eq!(pace.supply(small)?.inference_starts, 2 - one);
            assert_eq!(pace.supply(large)?.inference_starts, 6 - two);
            if two < 6 {
                let next = pace.reserve(models[two % 2], None, None, large)?;
                sent.push(next.ok().context("lost large place")?);
            }
        }
        assert!(pace.reserve("third", None, None, large)?.is_err());
        for request in sent.drain(..) {
            pace.settle(&request, &Charge::Refused)?;
        }
        if let Some(model) = models.get(one) {
            let next = pace.reserve(model, None, None, small)?;
            next.ok().context("lost small place")?;
        }
    }
    let restart = Pace::at(home, HOUR_MS)?;
    assert_eq!(restart.supply(small)?, Supply::default());
    let next = restart.reserve("first", None, None, large)?;
    let next = next.ok().context("lost independent plan")?;
    let hints = RateHints {
        min_remaining: Some(1),
        reset_secs: Some(45),
        window_exhausted: false,
    };
    restart.observe_limits(&next, hints)?;
    restart.settle(&next, &Charge::Refused)?;
    assert_eq!(pace.supply(|_| true)?, Supply::default());
    let early = Pace::at(home, HOUR_MS + 44_999)?;
    assert_eq!(early.supply(large)?, Supply::default());
    let fresh = Pace::at(home, HOUR_MS + 45_000)?;
    assert_eq!(fresh.supply(large)?.inference_starts, 6);
    assert_eq!(fresh.supply(small)?.inference_starts, 0);
    let active = fresh.reserve("second", None, None, large)?;
    let active = active.ok().context("missing restored place")?;
    fresh.observe_limits(&active, RateHints::default())?;
    assert_eq!(fresh.supply(large)?.inference_starts, 5);
    fs::write(home.join("budget.json"), "{}")?;
    assert_eq!(fresh.supply(large)?, Supply::default());
    write_plans(home, BOTH)?;
    assert_eq!(fresh.supply(large)?.inference_starts, 5);
    fresh.settle(&active, &Charge::Refused)?;
    let later = Pace::at(home, HOUR_MS + symbiote_core::request::CALL_MS_MAX)?;
    assert_eq!(later.supply(|_| true)?.inference_starts, 8);
    assert_eq!(later.accounts()[MODEL_KEY].today.reserved_usd(), 0.5);
    Ok(())
}
