use crate::settings;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::Path;
use symbiote_core::pace::{Account, RUN_USD, USD_DAY_MAX};
use symbiote_core::request::{Charge, FLYING_MAX, GROUP_MS, LISTED_MS, OPEN_MAX, Sent};
use symbiote_engine::database::{Database, Saving, record, rows};
use symbiote_engine::{Bill, BudgetStop, Origin, now_ms};

const FILE: &str = "ledger.db";
const SCHEMA: &str = include_str!("ledger.sql");
const VERSION: u32 = 2;
const LIMIT: &str = "budget.json";
const DAY_USD: f64 = 5.0;
const AT_ONCE: usize = 8;
const RECORD_BYTES_MAX: usize = 4096;
const REQUESTS_MAX: u64 = 200_000;
const ID_BYTES_MAX: usize = 24;
const BLOCKED_MS: u64 = 1_000;
const BILLS_MAX: u64 = 10_000;
const SENT: &str = "SELECT json_object(
  'id', id, 'model', model, 'refusals', refusals, 'at_ms', at_ms, 'closes_ms', closes_ms,
  'ended_ms', ended_ms, 'charge', json(charge),
  'is_cut', json(iif(ended_ms IS NULL AND next_ms IS NOT NULL, 'true', 'false'))
) FROM request WHERE ";
const PAID: &str = "SELECT json_object(
  'id', id, 'run', run, 'attempt', attempt, 'model', model,
  'at_ms', at_ms, 'ended_ms', ended_ms, 'charge', json(charge)
) FROM request WHERE project = ?1 AND charge IS NOT NULL AND NOT entered
ORDER BY run, id LIMIT ?2";
const _: () = {
    assert!(DAY_USD >= RUN_USD);
    assert!(DAY_USD <= USD_DAY_MAX);
    assert!(AT_ONCE <= FLYING_MAX);
    assert!(REQUESTS_MAX > OPEN_MAX as u64);
    assert!(BLOCKED_MS < LISTED_MS);
    assert!(BILLS_MAX > OPEN_MAX as u64);
    assert!(BILLS_MAX < REQUESTS_MAX);
};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    usd_per_day: Option<f64>,
    requests_at_once: Option<usize>,
}

pub(crate) struct Books<'a> {
    db: &'a Saving<'a>,
    pub(crate) account: Account,
    pub(crate) now: u64,
    at_once: usize,
}

pub fn store(home: &Path) -> Database {
    Database::new(home.join(FILE), SCHEMA, VERSION)
}

pub(super) fn change<T>(home: &Path, work: impl FnOnce(&mut Books<'_>) -> Result<T>) -> Result<T> {
    store(home).change(|db| {
        let mut books = Books::open(db, home)?;
        let known = books.account;
        let done = work(&mut books)?;
        assert!(books.account.jar.at_ms >= known.jar.at_ms);
        assert_eq!(books.account.today.unconfirmed_calls, count_open(db)?);
        if books.account != known {
            books.save()?;
        }
        Ok(done)
    })
}

fn count_open(db: &Saving<'_>) -> Result<u32> {
    let sql = "SELECT json(count(*)) FROM request WHERE charge IS NULL";
    let open: u32 = rows(db, sql, ())?.pop().context("missing count")?;
    ensure!(open as usize <= OPEN_MAX, "too many open requests");
    Ok(open)
}

impl<'a> Books<'a> {
    fn open(db: &'a Saving<'a>, home: &Path) -> Result<Self> {
        let now = now_ms()?;
        let saved = rows::<Account>(db, "SELECT record FROM account", ());
        let saved = saved.context("invalid budget")?.pop();
        let mut account = saved.unwrap_or_else(|| Account::new(now));
        let limit: Limit = settings::read(home, LIMIT)?;
        let day_usd = limit.usd_per_day.unwrap_or(DAY_USD);
        ensure!(
            (RUN_USD..=USD_DAY_MAX).contains(&day_usd),
            "usd_per_day in {LIMIT} must be {RUN_USD} to {USD_DAY_MAX}"
        );
        let at_once = limit.requests_at_once.unwrap_or(AT_ONCE);
        ensure!(
            (1..=FLYING_MAX).contains(&at_once),
            "requests_at_once in {LIMIT} must be 1 to {FLYING_MAX}"
        );
        account.limit(day_usd);
        account.today.unconfirmed_calls = count_open(db)?;
        ensure!(account.valid(), "invalid budget state");
        account.advance(now);
        assert!(account.valid());
        assert!(account.resting || account.jar.left_usd >= RUN_USD);
        Ok(Self {
            db,
            account,
            now,
            at_once,
        })
    }

    fn save(&self) -> Result<()> {
        ensure!(self.account.valid(), "invalid budget state");
        assert!(self.account.width() <= self.account.flights as usize);
        let record = record(&self.account, RECORD_BYTES_MAX)?;
        let sql = "INSERT INTO account VALUES (1, ?1)
            ON CONFLICT (id) DO UPDATE SET record = excluded.record";
        assert_eq!(self.db.execute(sql, [record])?, 1);
        Ok(())
    }

    pub(super) fn send(
        &mut self,
        model: &str,
        origin: Option<&Origin>,
    ) -> Result<Result<Sent, u64>> {
        let project = origin.map(|origin| origin.project.as_str());
        let run = origin.map(|origin| origin.run);
        let sql = "SELECT json_quote(id) FROM request
            WHERE charge = '\"unknown\"' AND project = ?1 AND run = ?2 LIMIT 1";
        let unpriced: Vec<u64> = rows(self.db, sql, (project, run))?;
        ensure!(unpriced.is_empty(), BudgetStop::UNPRICED);
        let sql = "SELECT json(next_ms) FROM request
            WHERE charge IS NULL AND next_ms IS NOT NULL AND project IS ?1 AND run IS ?2";
        let unknown: Vec<u64> = rows(self.db, sql, (project, run))?;
        assert!(unknown.len() <= OPEN_MAX);
        let looks = unknown
            .into_iter()
            .map(|next| next.saturating_sub(self.now));
        let sql = "SELECT json_quote(id) FROM request
            WHERE charge IS NULL AND next_ms IS NULL AND closes_ms > ?1";
        let flying: Vec<u64> = rows(self.db, sql, [self.now])?;
        assert!(flying.len() <= OPEN_MAX);
        let full = (flying.len() >= self.at_once).then_some(0);
        let blocked_ms = looks.chain(full).max();
        let blocked_ms = blocked_ms.map_or(0, |wait| wait.max(BLOCKED_MS));
        let wait_ms = self.account.call_wait_ms(self.now).max(blocked_ms);
        if wait_ms > 0 {
            return Ok(Err(wait_ms));
        }
        let is_full = self.account.today.unconfirmed_calls as usize >= OPEN_MAX;
        ensure!(!is_full, BudgetStop("too many requests without an answer"));
        let mut sent = self.account.send(model, self.now);
        let sql = "INSERT INTO request
              (project, run, attempt, model, refusals, at_ms, closes_ms)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
        let attempt = origin.map(|origin| origin.attempt);
        let row = (
            project,
            run,
            attempt,
            model,
            sent.refusals,
            sent.at_ms,
            sent.closes_ms,
        );
        assert_eq!(self.db.execute(sql, row)?, 1);
        sent.id = u64::try_from(self.db.last_insert_rowid())?;
        assert!(sent.id > 0);
        assert_eq!(sent.at_ms, self.now);
        let sql = "DELETE FROM request
            WHERE id <= ?1 AND charge <> '\"unknown\"' AND (entered OR run IS NULL)";
        self.db
            .execute(sql, [sent.id.saturating_sub(REQUESTS_MAX)])?;
        Ok(Ok(sent))
    }

    pub(super) fn ended(&self, id: u64) -> Result<()> {
        assert!(id > 0);
        let sql = "UPDATE request SET ended_ms = ?2, next_ms = ?2 + ?3
            WHERE id = ?1 AND charge IS NULL";
        assert!(self.db.execute(sql, (id, self.now, LISTED_MS))? <= 1);
        Ok(())
    }

    pub(super) fn runs_elsewhere(&self, project: &str) -> Result<usize> {
        assert!(!project.is_empty());
        let sql = "SELECT json_quote(max(id)) FROM request
            WHERE charge IS NULL AND next_ms IS NULL AND closes_ms > ?1 AND project <> ?2
            GROUP BY project, run";
        let runs: Vec<u64> = rows(self.db, sql, (self.now, project))?;
        assert!(runs.len() <= OPEN_MAX);
        Ok(runs.len())
    }

    pub(super) fn cut_off(&self, project: &str) -> Result<usize> {
        assert!(!project.is_empty());
        let sql = "UPDATE request SET next_ms = ?2 + ?3
            WHERE project = ?1 AND charge IS NULL AND next_ms IS NULL";
        let cut = self.db.execute(sql, (project, self.now, LISTED_MS))?;
        assert!(cut <= OPEN_MAX);
        Ok(cut)
    }

    pub(super) fn due(&self) -> Result<Vec<Sent>> {
        let sql =
            format!("{SENT} charge IS NULL AND coalesce(next_ms, closes_ms) <= ?1 ORDER BY id");
        let due: Vec<Sent> = rows(self.db, &sql, [self.now])?;
        assert!(due.len() <= OPEN_MAX);
        assert!(due.iter().all(|sent| sent.charge.is_none()));
        Ok(due)
    }

    pub(super) fn sent(&self, id: u64) -> Result<Sent> {
        assert!(id > 0);
        let mut found = rows(self.db, &format!("{SENT} id = ?1"), [id])?;
        assert!(found.len() <= 1);
        found.pop().context("missing request")
    }

    pub(super) fn near(&self, sent: &Sent) -> Result<Vec<Sent>> {
        let reach_ms = GROUP_MS + LISTED_MS;
        let sql = format!("{SENT} model = ?1 AND id <> ?2 AND at_ms BETWEEN ?3 AND ?4");
        let (from_ms, to_ms) = (sent.at_ms.saturating_sub(reach_ms), sent.at_ms + reach_ms);
        let near: Vec<Sent> = rows(self.db, &sql, (&sent.model, sent.id, from_ms, to_ms))?;
        let is_near = |other: &Sent| other.at_ms.abs_diff(sent.at_ms) <= reach_ms;
        assert!(near.iter().all(is_near));
        Ok(near)
    }

    pub(super) fn paid(&self, project: &str) -> Result<Vec<Bill>> {
        assert!(!project.is_empty());
        let bills: Vec<Bill> = rows(self.db, PAID, (project, BILLS_MAX))?;
        assert!(bills.is_sorted_by_key(|bill| (bill.run, bill.id)));
        Ok(bills)
    }

    pub(super) fn entered(&self, ids: &[u64]) -> Result<()> {
        assert!(ids.len() as u64 <= BILLS_MAX);
        let ids = record(&ids, RECORD_BYTES_MAX.max(ids.len() * ID_BYTES_MAX))?;
        let sql = "UPDATE request SET entered = 1 WHERE id IN (SELECT value FROM json_each(?1))";
        self.db.execute(sql, [ids])?;
        Ok(())
    }

    pub(super) fn look_again(&self, sent: &Sent) -> Result<()> {
        assert!(sent.charge.is_none());
        let next_ms = sent.next_look_ms(self.now);
        assert!(next_ms > self.now);
        let sql = "UPDATE request SET next_ms = ?2 WHERE id = ?1";
        assert_eq!(self.db.execute(sql, (sent.id, next_ms))?, 1);
        Ok(())
    }

    pub(crate) fn settle(&mut self, sent: &Sent, charge: &Charge) -> Result<()> {
        let sql = "UPDATE request
            SET charge = ?2, settled_ms = ?3, ended_ms = coalesce(ended_ms, ?3), entered = ?4
            WHERE id = ?1 AND charge IS NULL";
        let record = record(charge, RECORD_BYTES_MAX)?;
        let is_free = *charge == Charge::Refused;
        let settled = self.db.execute(sql, (sent.id, record, self.now, is_free))?;
        assert!(settled <= 1);
        if settled == 1 {
            self.account.settle(sent, charge, self.now);
        }
        assert!(self.account.valid());
        Ok(())
    }
}
