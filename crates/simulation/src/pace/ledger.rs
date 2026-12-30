use super::close;
use crate::Stream;
use crate::fuse::{self, Cut};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use symbiote_core::pace::DAY_MS;
use symbiote_core::request::{
    CALL_MS_MAX, Charge, GROUP_MS, LISTED_MS, LOST_NANO_USD as LOST, Listed, OPEN_MAX, Sent,
};
use symbiote_engine::database::{Database, rows};
use symbiote_engine::process::MODEL_KEY;
use symbiote_engine::{Origin, now_ms};
use symbiote_providers::budget::{Pace, store};
use tempfile::tempdir;

const PRICE: u64 = 50_000_000;
const MINUTE_MS: u64 = 60_000;

pub(super) fn replay() -> Result<()> {
    listed_late()?;
    never_listed()?;
    overlapping()?;
    failed_together()?;
    beyond_reach()?;
    seconds_apart()?;
    cut_short()?;
    without_end("", 8)?;
    without_end(r#","requests_at_once":24"#, 24)?;
    interrupted()
}

pub(crate) fn pass(home: &Path, ms: u64) -> Result<()> {
    let sql = "UPDATE request SET at_ms = at_ms - ?1, closes_ms = closes_ms - ?1,
        next_ms = next_ms - ?1, ended_ms = ended_ms - ?1, settled_ms = settled_ms - ?1";
    store(home).change(|db| Ok(db.execute(sql, [ms]).map(|_| ())?))
}

pub(super) fn origin(project: &str, run: u64) -> Origin {
    Origin {
        project: project.into(),
        run,
        attempt: 5,
        step: "any".into(),
    }
}

fn row(id: &str, sent: &Sent, nano_usd: u64) -> Listed {
    Listed {
        id: id.into(),
        start_ms: sent.at_ms + 200,
        end_ms: sent.at_ms + 900,
        nano_usd,
    }
}

fn back(mut row: Listed, ms: u64) -> Listed {
    row.start_ms -= ms;
    row.end_ms -= ms;
    row
}

pub(crate) fn booked(home: &Path) -> Result<(u64, u32)> {
    booked_with(home, &Pace::acquire_in(home, None)?)
}

pub(crate) fn booked_with(home: &Path, reopened: &Pace) -> Result<(u64, u32)> {
    let sql = "SELECT json_array(
        coalesce(sum(iif(charge = '\"unknown\"', ?1, nano_usd)), 0), count(*) - count(charge)
    ) FROM request";
    let (nano_usd, open) = store(home).read(sql, [LOST])?.pop().context("no sum")?;
    let today = reopened.accounts()[MODEL_KEY].today;
    assert!(
        close(today.estimated_usd, nano_usd as f64 / 1e9),
        "{today:?}"
    );
    assert_eq!(today.unconfirmed_calls, open);
    Ok((nano_usd, open))
}

fn listed_late() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let (own, next, other) = (origin("a", 7), origin("a", 8), origin("b", 7));
    let send = |from| pace.send("any", from)?.ok().context("held back");
    let (lost, beside) = (send(Some(&own))?, send(Some(&own))?);
    pace.settle(&beside, &Charge::Answered(PRICE))?;
    pace.settle(&beside, &Charge::Answered(PRICE))?;
    assert_eq!(booked(dir.path())?, (PRICE, 1), "paid twice for one answer");
    pace.ended(&lost)?;
    for look in [None, Some(&[][..])] {
        assert_eq!(pace.claim(&lost, look)?, None, "gave up a charge");
        let held = pace.send("any", Some(&own))?;
        let is_held = held.is_err_and(|wait_ms| wait_ms > 0);
        assert!(is_held, "asked again blindly");
        assert_eq!(booked(dir.path())?, (PRICE, 1));
    }
    for from in [Some(&next), Some(&other), None] {
        pace.settle(&send(from)?, &Charge::Refused)?;
    }
    assert!(pace.due()?.is_empty(), "looks without a pause");
    pass(dir.path(), 15 * MINUTE_MS)?;
    let late = pace.due()?.pop().context("never looks again")?;
    assert_eq!(late.id, lost.id);
    let paid = row("late", &late, 3);
    for _ in 0..2 {
        let charge = pace.claim(&late, Some(std::slice::from_ref(&paid)))?;
        assert_eq!(charge, Some(Charge::Listed(paid.clone())));
        assert_eq!(booked(dir.path())?, (PRICE + 3, 0), "not paid once");
    }
    pace.settle(&send(Some(&own))?, &Charge::Refused)
}

fn never_listed() -> Result<()> {
    let own = origin("a", 7);
    for (list, over_ms) in [(Some(&[][..]), CALL_MS_MAX), (None, CALL_MS_MAX + DAY_MS)] {
        let dir = tempdir()?;
        let pace = Pace::acquire_in(dir.path(), None)?;
        let send = || pace.send("any", Some(&own))?.ok().context("held back");
        pace.ended(&send()?)?;
        pass(dir.path(), over_ms - MINUTE_MS)?;
        let open = pace.due()?.pop().context("not due")?;
        assert_eq!(pace.claim(&open, list)?, None, "closed it too early");
        assert!(send().is_err(), "asked again blindly");
        assert_eq!(booked(dir.path())?, (0, 1), "released an unknown charge");
        pass(dir.path(), MINUTE_MS)?;
        for _ in 0..2 {
            let closed = pace.claim(&open, list)?;
            assert_eq!(closed, Some(Charge::Unknown));
            assert_eq!(booked(dir.path())?, (LOST, 0), "an unknown charge was free");
        }
        goes_on(dir.path(), &own, open.id)?;
    }
    Ok(())
}

fn goes_on(home: &Path, own: &Origin, unknown: u64) -> Result<()> {
    let books = store(home);
    let pace = Pace::acquire_in(home, None)?;
    let elsewhere = Origin {
        run: own.run + 9,
        ..own.clone()
    };
    let flying = pace
        .send("any", Some(&elsewhere))?
        .ok()
        .context("held back")?;
    for (run, cut) in [(elsewhere.run, 0), (elsewhere.run + 1, 1)] {
        let others = BTreeSet::from([run]);
        assert_eq!(pace.cut_off(&own.project, &others)?, cut, "{run}");
    }
    pace.settle(&flying, &Charge::Refused)?;
    let pay = |from: &Origin| -> Result<u64> {
        let sent = pace.send("any", Some(from))?.ok().context("held back")?;
        pace.settle(&sent, &Charge::Answered(PRICE))?;
        Ok(sent.id)
    };
    let (next, kept) = (pay(own)?, pay(&origin("a", 8))?);
    assert_eq!(booked(home)?, (LOST + 2 * PRICE, 0), "gave the hold back");
    let entered = "UPDATE request SET entered = 1 WHERE id IN (?1, ?2)";
    books.change(|db| Ok(db.execute(entered, [unknown, next])?))?;
    let far =
        "INSERT INTO request (id, key, model, refusals, at_ms, closes_ms, ended_ms, settled_ms,
        charge, entered) VALUES (1000000, 'any', 'any', 0, 0, 0, 0, 0, '\"refused\"', 1)";
    books.change(|db| Ok(db.execute(far, ())?))?;
    let last = pay(own)?;
    let ids: Vec<u64> = books.read("SELECT json_quote(id) FROM request ORDER BY id", ())?;
    assert_eq!(ids, [kept, 1_000_000, last], "erased an open account");
    Ok(())
}

fn overlapping() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let send = |run| -> Result<Sent> {
        let sent = pace.send("any", Some(&origin("a", run)))?;
        sent.ok().context("held back")
    };
    let (answered, refused, lost) = (send(1)?, send(2)?, send(3)?);
    pace.settle(&answered, &Charge::Answered(PRICE))?;
    pace.settle(&refused, &Charge::Refused)?;
    pace.ended(&lost)?;
    let paid = [(&answered, PRICE), (&refused, 0), (&lost, 3)];
    let paid = paid.map(|(sent, nano)| row(&sent.id.to_string(), sent, nano));
    let early = pace.claim(&lost, Some(&paid))?;
    assert_eq!(early, None, "chose before its own row can show");
    pass(dir.path(), MINUTE_MS)?;
    let paid = paid.map(|row| back(row, MINUTE_MS));
    let foreign = pace.claim(&lost, Some(&paid[..2]))?;
    assert_eq!(foreign, None, "took a neighbour's charge");
    let own = pace.claim(&lost, Some(&paid))?;
    assert_eq!(own, Some(Charge::Listed(paid[2].clone())));
    assert_eq!(booked(dir.path())?, (PRICE + 3, 0));

    let twins = [send(4)?, send(5)?];
    twins.iter().try_for_each(|twin| pace.ended(twin))?;
    pass(dir.path(), CALL_MS_MAX - MINUTE_MS)?;
    let rows = twins.each_ref();
    let rows = rows.map(|twin| back(row(&twin.id.to_string(), twin, twin.id), CALL_MS_MAX));
    let shown = rows.clone().map(|mut row| {
        (row.start_ms, row.end_ms) = (row.start_ms + MINUTE_MS, row.end_ms + MINUTE_MS);
        row
    });
    for list in [&shown[..], &shown[..1]] {
        for twin in &twins {
            let guess = pace.claim(twin, Some(list))?;
            assert_eq!(guess, None, "guessed whose charge it is");
        }
        assert_eq!(booked(dir.path())?, (PRICE + 3, 2));
    }
    pass(dir.path(), MINUTE_MS)?;
    for (nr, twin) in (1..).zip(&twins) {
        let closed = pace.claim(twin, Some(&rows[..1]))?;
        assert_eq!(closed, Some(Charge::Unknown), "guessed at the end");
        assert_eq!(booked(dir.path())?.0, PRICE + 3 + nr * LOST);
    }
    Ok(())
}

fn sent_apart(pace: &Pace, home: &Path, gaps_ms: &[u64]) -> Result<Vec<Sent>> {
    let runs = 1..=gaps_ms.len() as u64;
    for run in runs.clone() {
        let sent = pace.send("any", Some(&origin("a", run)))?;
        pace.ended(&sent.ok().context("held back")?)?;
    }
    let sql = "UPDATE request SET closes_ms = closes_ms - at_ms + ?2,
        next_ms = next_ms - at_ms + ?2, ended_ms = ?2, at_ms = ?2 WHERE run = ?1";
    let mut at_ms = now_ms()? - MINUTE_MS - gaps_ms.iter().sum::<u64>();
    for (run, gap_ms) in runs.zip(gaps_ms) {
        let moved = store(home).change(|db| Ok(db.execute(sql, [run, at_ms])?))?;
        assert_eq!(moved, 1, "one request each");
        at_ms += gap_ms;
    }
    let lost = pace.due()?;
    assert_eq!(lost.len(), gaps_ms.len());
    Ok(lost)
}

fn failed_together() -> Result<()> {
    for gaps_ms in [&[1_000, 2_000, 0][..], &[1_200; 8]] {
        let dir = tempdir()?;
        let pace = Pace::acquire_in(dir.path(), None)?;
        let lost = sent_apart(&pace, dir.path(), gaps_ms)?;
        let open = lost.len() as u32;
        let failed = |sent: &Sent| row(&sent.id.to_string(), sent, 0);
        let rows: Vec<_> = lost.iter().map(failed).collect();
        let mut unlike = rows.clone();
        unlike[1].nano_usd = PRICE;
        for (list, unsure) in [(&rows[1..], &lost[..]), (&unlike[..], &lost[..2])] {
            for sent in unsure {
                let guess = pace.claim(sent, Some(list))?;
                assert_eq!(guess, None, "guessed who failed for free");
            }
        }
        assert_eq!(booked(dir.path())?, (0, open));
        for (sent, row) in lost.iter().zip(&rows).rev() {
            let charge = pace.claim(sent, Some(&rows))?;
            assert_eq!(
                charge,
                Some(Charge::Listed(row.clone())),
                "waits for a known price"
            );
        }
        assert_eq!(booked(dir.path())?, (0, 0));
        let again = pace.send("any", Some(&origin("a", 1)))?;
        pace.settle(&again.ok().context("still blocked")?, &Charge::Refused)?;
    }
    Ok(())
}

fn beyond_reach() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let lost = sent_apart(&pace, dir.path(), &[4_000, 4_500, 4_500, 4_500, 0])?;
    let failed = |sent: &Sent| row(&sent.id.to_string(), sent, 0);
    let rows: Vec<_> = lost[1..].iter().map(failed).collect();
    assert_eq!(rows.len(), 4);
    let guess = pace.claim(&lost[0], Some(&rows))?;
    assert_eq!(guess, None, "counted what an unseen request explains");
    Ok(())
}

fn seconds_apart() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let send = |model| pace.send(model, None)?.ok().context("held back");
    let early = send("any")?;
    pass(dir.path(), 8_000)?;
    let (late, _) = (send("any")?, send("another")?);
    for sent in [&early, &late] {
        pace.ended(sent)?;
    }
    pass(dir.path(), MINUTE_MS)?;
    let rows = [back(row("late", &late, 3), MINUTE_MS)];
    for (sent, own) in [(&early, false), (&late, true), (&early, false)] {
        let charge = pace.claim(sent, Some(&rows))?;
        assert_eq!(charge.is_some(), own, "took a neighbour's charge");
    }
    assert_eq!(booked(dir.path())?, (3, 2));
    Ok(())
}

fn cut_short() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let (own, other) = (origin("a", 7), origin("b", 7));
    let send = |from| pace.send("any", Some(from))?.ok().context("held back");
    let (cut, _running) = (send(&own)?, send(&other)?);
    assert_eq!(pace.cut_off("a", &BTreeSet::new())?, 1);
    let held = pace.send("any", Some(&own))?;
    assert!(held.is_err(), "forgot what it sent");
    assert!(pace.due()?.is_empty(), "looks before its row can show");
    pass(dir.path(), LISTED_MS)?;
    let due: Vec<_> = pace.due()?.into_iter().map(|sent| sent.id).collect();
    assert_eq!(due, [cut.id], "gave up a running request");
    let paid = back(row("cut", &cut, 9), LISTED_MS);
    let new = pace.claim(&cut, Some(std::slice::from_ref(&paid)))?;
    assert_eq!(new, None, "took what may be a running request's charge");
    pass(dir.path(), MINUTE_MS)?;
    let paid = [back(paid, MINUTE_MS)];
    assert_eq!(pace.cut_off("b", &BTreeSet::new())?, 1);
    assert_eq!(pace.claim(&cut, Some(&paid))?, None, "guessed whose it is");
    let runs_on = "UPDATE request SET next_ms = NULL WHERE project = 'b'";
    store(dir.path()).change(|db| Ok(db.execute(runs_on, ())?))?;
    let charge = pace.claim(&cut, Some(&paid))?;
    assert_eq!(charge, Some(Charge::Listed(paid[0].clone())));
    assert_eq!(booked(dir.path())?, (9, 1), "lost a dead request");
    Ok(())
}

fn without_end(set: &str, at_once: usize) -> Result<()> {
    let dir = tempdir()?;
    let limit = format!(r#"{{"BOUNDLESS_API_KEY":{{"usd_per_day":72{set}}}}}"#);
    fs::write(dir.path().join("budget.json"), limit)?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    for run in 1..=OPEN_MAX {
        let sent = pace.send("any", Some(&origin("a", run as u64)))?;
        let sent = sent.ok().context("held back")?;
        if run >= at_once {
            let held = pace.send("any", None)?.err();
            assert_eq!(held, Some(1_000), "more than {at_once} in the air");
            pace.ended(&sent)?;
        }
    }
    assert!(
        pace.send("any", None).is_err(),
        "unknown charges without end"
    );
    assert_eq!(pace.supply(|_| true)?.inference_starts, 0);
    let sql = "DELETE FROM request WHERE charge IS NULL";
    store(dir.path()).change(|db| Ok(db.execute(sql, ())?))?;
    assert_eq!(booked(dir.path())?, (0, 0), "counts rows that are gone");
    Ok(())
}

struct Told {
    sent: Sent,
    row: Option<Listed>,
    over_ms: u64,
    shown_ms: u64,
    next_ms: u64,
}

impl Told {
    fn new(stream: &mut Stream, id: u64, at_ms: u64, price: u64) -> Self {
        let start_ms = at_ms + 90 + stream.next() % 2_000;
        let end_ms = start_ms + stream.next() % 60_000;
        let fate = stream.next() % 8;
        let (is_killed, is_left_early) = (fate == 0, fate == 1);
        let over_ms = if is_left_early { start_ms } else { end_ms } + 400;
        let nano_usd = price * u64::from(fate != 4);
        Self {
            sent: Sent {
                id,
                key: "any".into(),
                model: "any".into(),
                refusals: 0,
                at_ms,
                closes_ms: at_ms + CALL_MS_MAX,
                ended_ms: (!is_killed).then_some(over_ms),
                is_cut: is_killed,
                charge: match fate {
                    0..4 => None,
                    4 => Some(Charge::Refused),
                    _ => Some(Charge::Answered(nano_usd)),
                },
            },
            row: (fate != 3).then_some(Listed {
                id: id.to_string(),
                start_ms,
                end_ms,
                nano_usd,
            }),
            over_ms,
            shown_ms: end_ms + 100 + stream.next() % 1_900,
            next_ms: over_ms + [500, 90_000][usize::from(is_killed)],
        }
    }

    fn known(&self, now: u64) -> Option<Sent> {
        let mut sent = self.sent.clone();
        if self.over_ms > now {
            (sent.ended_ms, sent.is_cut, sent.charge) = (None, false, None);
        }
        (sent.at_ms <= now).then_some(sent)
    }

    fn is_plain(&self) -> bool {
        let row = self.row.as_ref();
        row.is_some_and(|row| row.end_ms < self.over_ms)
    }
}

pub(super) fn kept_apart() -> Result<()> {
    let (mut found, mut unknown, mut alike) = ([0; 3], [0; 3], [0; 3]);
    let orders = (0..3_000).map(|seed| (seed, false));
    for (seed, is_alike) in orders.chain((0..1_000).map(|seed| (seed, true))) {
        let crowd = (seed % 3) as usize;
        let mut told = crowded(seed, is_alike);
        while look(&mut told) {}
        let mut taken = BTreeSet::new();
        for told in &told {
            match told.sent.charge.as_ref().context("still open")? {
                Charge::Listed(own) if is_alike => {
                    assert!(told.row.is_some(), "seed {seed}: guessed a charge");
                    assert!(taken.insert(&own.id), "seed {seed}: gave {} twice", own.id);
                    alike[crowd] += 1;
                }
                Charge::Listed(own) => {
                    assert_eq!(Some(own), told.row.as_ref(), "seed {seed}");
                    found[crowd] += 1;
                }
                Charge::Unknown if !is_alike => {
                    unknown[crowd] += u32::from(told.is_plain());
                }
                Charge::Unknown | Charge::Answered(_) | Charge::Refused => {}
            }
        }
    }
    assert_eq!(unknown[2], 0, "lost a charge nobody else could own");
    assert!(found[1] > unknown[1], "gave up what it could tell apart");
    assert!(unknown[0] > found[0], "guessed in a crowd");
    assert!(alike[0] > found[0], "waits though one price fits all");
    Ok(())
}

fn crowded(seed: u64, is_alike: bool) -> Vec<Told> {
    let gap_ms = [700, 4_000, 30_000][(seed % 3) as usize];
    let (mut stream, mut at_ms) = (Stream(seed), 0);
    let told = (1..=30).map(|id| {
        at_ms += gap_ms / 2 + stream.next() % gap_ms;
        Told::new(&mut stream, id, at_ms, if is_alike { 0 } else { id })
    });
    told.collect()
}

fn look(told: &mut [Told]) -> bool {
    let open = told.iter().enumerate();
    let open = open.filter(|(_, told)| told.sent.charge.is_none());
    let Some((now, place)) = open.map(|(place, told)| (told.next_ms, place)).min() else {
        return false;
    };
    let own = told[place].sent.clone();
    let is_near = |told: &&Told| told.sent.at_ms.abs_diff(own.at_ms) <= GROUP_MS + LISTED_MS;
    let near: Vec<_> = told.iter().filter(is_near).collect();
    let rows = near.iter().filter(|told| told.shown_ms <= now);
    let rows: Vec<_> = rows.filter_map(|told| told.row.clone()).collect();
    let near = near.iter().filter(|told| told.sent.id != own.id);
    let near: Vec<_> = near.filter_map(|told| told.known(now)).collect();
    let charge = own.reconcile(Some(&rows), &near, now);
    assert!(charge != Some(Charge::Unknown) || now >= own.closes_ms);
    told[place].next_ms = own.next_look_ms(now);
    told[place].sent.charge = charge;
    true
}

fn interrupted() -> Result<()> {
    let own = origin("a", 7);
    type Work = fn(&Pace, &Origin, &Sent) -> Result<()>;
    let works: [Work; 7] = [
        |pace, own, _| pace.send("any", Some(own)).map(|_| ()),
        |pace, _, sent| pace.settle(sent, &Charge::Answered(PRICE)),
        |pace, _, sent| pace.settle(sent, &Charge::Refused),
        |pace, _, sent| pace.ended(sent),
        |pace, _, sent| pace.claim(sent, Some(&[row("own", sent, 3)])).map(|_| ()),
        |pace, _, sent| pace.claim(sent, None).map(|_| ()),
        |pace, _, _| pace.cut_off("a", &BTreeSet::new()).map(|_| ()),
    ];
    for (nr, work) in works.into_iter().enumerate() {
        let dir = tempdir()?;
        let pace = Pace::acquire_in(dir.path(), None)?;
        let sent = pace.send("any", Some(&own))?.ok().context("held back")?;
        let books = store(dir.path());
        fuse::light(&books, &["account", "request"], Cut::AtWrite)?;
        let before = saved(&books)?;
        let mut cuts = 0;
        fuse::refuel(&books, cuts)?;
        while work(&pace, &own, &sent).is_err() {
            assert_eq!(
                saved(&books)?,
                before,
                "work {nr} saved half after {cuts} writes"
            );
            cuts += 1;
            fuse::refuel(&books, cuts)?;
        }
        assert!(cuts > 0, "work {nr} wrote nothing");
        assert_ne!(saved(&books)?, before);
        booked(dir.path())?;
    }
    Ok(())
}

fn saved(books: &Database) -> Result<Vec<Value>> {
    let sql = "SELECT json(record) FROM account UNION ALL SELECT
        json_array(id, at_ms, ended_ms, next_ms, closes_ms, settled_ms, charge) FROM request";
    books.change(|db| rows(db, sql, ()))
}

pub(super) fn conservation() -> Result<()> {
    for pair in 0..16 {
        let dir = tempdir()?;
        let home = dir.path();
        let pace = Pace::at(home, MINUTE_MS)?;
        let send = |model| pace.send(model, None)?.ok().context("missing hold");
        let sent = [send("first")?, send("second")?];
        assert_eq!(booked_with(home, &Pace::at(home, MINUTE_MS)?)?, (0, 2));
        let mut total = 0;
        for (index, request) in sent.iter().enumerate() {
            let (charge, amount) = match (pair >> (index * 2)) & 3 {
                0 => (Charge::Refused, 0),
                1 => (Charge::Unknown, LOST),
                2 => (Charge::Answered(PRICE), PRICE),
                _ => {
                    let listed = row(&request.model, request, PRICE * 2);
                    (Charge::Listed(listed), PRICE * 2)
                }
            };
            total += amount;
            pace.settle(request, &charge)?;
            let reopened = Pace::at(home, MINUTE_MS)?;
            reopened.settle(request, &charge)?;
            let booked = booked_with(home, &Pace::at(home, MINUTE_MS)?)?;
            assert_eq!(booked, (total, 1 - index as u32));
            assert_eq!(charge.nano_usd().is_none(), charge == Charge::Unknown);
        }
    }
    Ok(())
}
