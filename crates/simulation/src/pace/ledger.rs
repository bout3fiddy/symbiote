use super::close;
use crate::Stream;
use crate::fuse::{self, Cut};
use anyhow::{Context, Result};
use serde_json::Value;
use std::fs;
use std::path::Path;
use symbiote_core::request::{CALL_MS_MAX, Charge, LISTED_MS, Listed, OPEN_MAX, Sent};
use symbiote_engine::Origin;
use symbiote_engine::database::{Database, rows};
use symbiote_providers::budget::{Pace, store};
use tempfile::tempdir;

const PRICE: u64 = 50_000_000;

pub(super) fn replay() -> Result<()> {
    unknown_charge()?;
    seconds_apart()?;
    cut_short()?;
    interrupted()
}

pub(crate) fn pass(home: &Path, ms: u64) -> Result<()> {
    let sql = "UPDATE request SET at_ms = at_ms - ?1, closes_ms = closes_ms - ?1,
        next_ms = next_ms - ?1, ended_ms = ended_ms - ?1, settled_ms = settled_ms - ?1";
    store(home).change(|db| Ok(db.execute(sql, [ms]).map(|_| ())?))
}

fn origin(project: &str, run: u64) -> Origin {
    Origin {
        project: project.into(),
        run,
        attempt: 5,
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

pub(crate) fn booked(home: &Path) -> Result<(u64, u32)> {
    let sql = "SELECT json_array(coalesce(sum(nano_usd), 0), count(*) - count(charge))
        FROM request";
    let (nano_usd, open) = store(home).read(sql, ())?.pop().context("no sum")?;
    let today = Pace::acquire_in(home, None)?.account_snapshot().today;
    assert!(
        close(today.estimated_usd, nano_usd as f64 / 1e9),
        "{today:?}"
    );
    assert_eq!(today.unconfirmed_calls, open);
    Ok((nano_usd, open))
}

fn unknown_charge() -> Result<()> {
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let (own, next, other) = (origin("a", 7), origin("a", 8), origin("b", 7));
    let send = |from| pace.send("any", from)?.ok().context("held back");
    let (lost, beside) = (send(Some(&own))?, send(Some(&own))?);
    pace.settle(&beside, &Charge::Answered(PRICE))?;
    pace.settle(&beside, &Charge::Answered(PRICE))?;
    assert_eq!(booked(dir.path())?, (PRICE, 1), "paid twice for one answer");
    pace.ended(&lost, false)?;
    for look in [None, Some(&[][..])] {
        assert_eq!(pace.claim(&lost, look)?, None, "gave up a charge");
        let held = pace.send("any", Some(&own))?;
        let is_held = held.is_err_and(|wait_ms| wait_ms > 0);
        assert!(is_held, "asked again blindly");
        assert_eq!(booked(dir.path())?, (PRICE, 1));
    }
    for from in [Some(&next), None] {
        pace.settle(&send(from)?, &Charge::Refused)?;
    }
    assert!(pace.due()?.is_empty(), "looks without a pause");
    let twin = send(Some(&other))?;
    pace.ended(&twin, false)?;
    pass(dir.path(), 60_000)?;
    let due = pace.due()?;
    let ids: Vec<_> = due.iter().map(|sent| sent.id).collect();
    assert_eq!(ids, [lost.id, twin.id], "never looks again");
    let rows = [row("late", &due[0], 3)];
    for _ in 0..2 {
        let paid = [&lost, &twin].map(|sent| pace.claim(sent, Some(&rows)));
        let paid = paid.into_iter().collect::<Result<Vec<_>>>()?;
        let paid: Vec<_> = paid.into_iter().flatten().collect();
        assert_eq!(paid, [Charge::Listed(rows[0].clone())], "not paid once");
        assert_eq!(booked(dir.path())?, (PRICE + 3, 1));
    }
    pass(dir.path(), 30_000)?;
    assert!(pace.due()?.is_empty(), "asks for the list without end");
    pass(dir.path(), CALL_MS_MAX)?;
    let open = pace.due()?.pop().context("not due")?;
    let taken = row("late", &open, 3);
    assert_eq!(pace.claim(&open, None)?, None, "guessed without a list");
    let missing = pace.claim(&open, Some(&[taken]))?;
    assert_eq!(missing, Some(Charge::Missing), "one row paid twice");
    assert_eq!(booked(dir.path())?, (PRICE + 3, 0));
    for from in [&own, &other] {
        pace.settle(&send(Some(from))?, &Charge::Refused)?;
    }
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
        pace.ended(sent, false)?;
    }
    let rows = [row("late", &late, 3)];
    for (sent, own) in [(&early, false), (&late, true), (&early, false)] {
        let charge = pace.claim(sent, Some(&rows))?;
        assert_eq!(charge.is_some(), own, "took a neighbour's charge");
    }
    assert_eq!(booked(dir.path())?, (3, 2));
    Ok(())
}

fn cut_short() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("budget.json"), r#"{"usd_per_day":72}"#)?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let (own, other) = (origin("a", 7), origin("b", 7));
    let send = |from| pace.send("any", Some(from))?.ok().context("held back");
    let (cut, running) = (send(&own)?, send(&other)?);
    assert_eq!(pace.cut_off("a")?, 1);
    assert!(
        pace.send("any", Some(&own))?.is_err(),
        "forgot what it sent"
    );
    let due: Vec<_> = pace.due()?.into_iter().map(|sent| sent.id).collect();
    assert_eq!(due, [cut.id], "gave up a running request");
    pace.settle(&running, &Charge::Answered(1))?;
    pace.settle(&send(&other)?, &Charge::Answered(1))?;
    let listed = Charge::Listed(row("cut", &cut, 9));
    let charge = pace.claim(&cut, Some(&[row("cut", &cut, 9)]))?;
    assert_eq!(charge, Some(listed), "lost a dead request");
    pace.ended(&send(&own)?, true)?;
    pass(dir.path(), LISTED_MS)?;
    let closed = pace.due()?.pop().context("not due")?;
    assert_eq!(pace.claim(&closed, Some(&[]))?, Some(Charge::Missing));
    assert_eq!(booked(dir.path())?, (11, 0));
    for _ in 0..OPEN_MAX {
        send(&other)?;
    }
    assert!(
        pace.send("any", None).is_err(),
        "unknown charges without end"
    );
    let sql = "DELETE FROM request WHERE charge IS NULL";
    store(dir.path()).change(|db| Ok(db.execute(sql, ())?))?;
    assert_eq!(booked(dir.path())?, (11, 0), "counts rows that are gone");
    Ok(())
}

struct Told {
    sent: Sent,
    row: Option<Listed>,
    shown_ms: u64,
    next_ms: u64,
}

impl Told {
    fn new(stream: &mut Stream, id: u64, at_ms: u64) -> Self {
        let start_ms = at_ms + 90 + stream.next() % 2_000;
        let end_ms = start_ms + stream.next() % 60_000;
        let nano_usd = 1 + stream.next() % 1_000;
        let fate = stream.next() % 8;
        let (is_killed, is_left_early) = (fate == 0, fate == 1);
        let ended_ms = if is_left_early { start_ms } else { end_ms } + 400;
        Self {
            sent: Sent {
                id,
                model: "any".into(),
                refusals: 0,
                at_ms,
                closes_ms: at_ms + CALL_MS_MAX,
                ended_ms: (!is_killed).then_some(ended_ms),
                charge: (fate > 3).then_some(Charge::Answered(nano_usd)),
            },
            row: (fate != 3).then_some(Listed {
                id: id.to_string(),
                start_ms,
                end_ms,
                nano_usd,
            }),
            shown_ms: end_ms + 100 + stream.next() % 1_900,
            next_ms: ended_ms + [500, 90_000][usize::from(is_killed)],
        }
    }

    fn known(&self, now: u64) -> Option<Sent> {
        let mut sent = self.sent.clone();
        if sent.ended_ms > Some(now) {
            (sent.ended_ms, sent.charge) = (None, None);
        }
        (sent.at_ms <= now).then_some(sent)
    }
}

pub(super) fn kept_apart() -> Result<()> {
    for seed in 0..3_000 {
        let gap_ms = [700, 4_000, 30_000][(seed % 3) as usize];
        let (mut stream, mut at_ms) = (Stream(seed), 0);
        let mut told: Vec<_> = (1..=30)
            .map(|id| {
                at_ms += gap_ms / 2 + stream.next() % gap_ms;
                Told::new(&mut stream, id, at_ms)
            })
            .collect();
        while look(&mut told) {}
        let paid = |told: &Told| told.sent.charge.as_ref()?.nano_usd();
        let owed = |told: &Told| told.row.as_ref().map(|row| row.nano_usd);
        let sum = |of: fn(&Told) -> Option<u64>| told.iter().filter_map(of).sum::<u64>();
        assert_eq!(sum(paid), sum(owed), "seed {seed}");
        if gap_ms > 20_000 {
            assert!(
                told.iter().all(|told| paid(told) == owed(told)),
                "seed {seed}"
            );
        }
    }
    Ok(())
}

fn look(told: &mut [Told]) -> bool {
    let open = told.iter().enumerate();
    let open = open.filter(|(_, told)| told.sent.charge.is_none());
    let Some((now, place)) = open.map(|(place, told)| (told.next_ms, place)).min() else {
        return false;
    };
    let rows = told.iter().filter(|told| told.shown_ms <= now);
    let rows: Vec<_> = rows.filter_map(|told| told.row.clone()).collect();
    let mut near: Vec<_> = told.iter().filter_map(|told| told.known(now)).collect();
    let own = told[place].sent.clone();
    near.retain(|sent| sent.id != own.id);
    let charge = own.reconcile(&rows, &near, now);
    assert!(charge != Some(Charge::Missing) || now >= own.closes_ms);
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
        |pace, _, sent| pace.ended(sent, true),
        |pace, _, sent| pace.claim(sent, Some(&[row("own", sent, 3)])).map(|_| ()),
        |pace, _, sent| pace.claim(sent, None).map(|_| ()),
        |pace, _, _| pace.cut_off("a").map(|_| ()),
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
