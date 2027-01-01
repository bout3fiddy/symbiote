use crate::settings;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use symbiote_core::pace::{
    AT_ONCE, Account, DAY_MS, HUNT_USD, RUN_USD, Refusal, Supply, USD_DAY_MAX,
};
use symbiote_core::request::{
    Charge, FLYING_MAX, GROUP_MS, HOLD_NANO_USD, LISTED_MS, LOST_NANO_USD, OPEN_MAX, Sent,
};
use symbiote_core::share::{PERIOD_MS, Spent};
use symbiote_engine::database::{Database, Saving, record, rows};
use symbiote_engine::process::MODEL_KEY;
use symbiote_engine::{Bill, BudgetStop, Origin, now_ms};

const FILE: &str = "ledger.db";
const SCHEMA: &str = include_str!("ledger.sql");
const VERSION: u32 = 3;
const LIMIT: &str = "budget.json";
const DAY_USD: f64 = 5.0;
const KEYS_MAX: usize = 8;
const RECORD_BYTES_MAX: usize = 4096;
const REQUESTS_MAX: u64 = 200_000;
const ID_BYTES_MAX: usize = 24;
pub(super) const BLOCKED_MS: u64 = 1_000;
const BILLS_MAX: u64 = 10_000;
const SENT: &str = "SELECT json_object(
  'id', id, 'key', key, 'model', model, 'refusals', refusals,
  'at_ms', at_ms, 'closes_ms', closes_ms,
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
    assert!(KEYS_MAX > 0);
    assert!(REQUESTS_MAX > OPEN_MAX as u64);
    assert!(BLOCKED_MS < LISTED_MS);
    assert!(BILLS_MAX > OPEN_MAX as u64);
    assert!(BILLS_MAX < REQUESTS_MAX);
};

#[derive(Deserialize)]
struct Outstanding {
    key: String,
    flying: bool,
    unassigned: bool,
}

#[derive(Deserialize)]
struct Last {
    key: String,
    preferred: Option<String>,
    is_refused: bool,
}

pub type Accounts = BTreeMap<String, Account>;
type Limits = BTreeMap<String, Limit>;

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    usd_per_day: Option<f64>,
    requests_at_once: Option<usize>,
}

impl Limit {
    fn at_once(self) -> usize {
        let most = self.requests_at_once.unwrap_or(AT_ONCE);
        assert!((1..=FLYING_MAX).contains(&most));
        most
    }
}

pub(crate) struct Books<'a> {
    db: &'a Saving<'a>,
    pub(crate) accounts: Accounts,
    pub(crate) now: u64,
}

pub fn store(home: &Path) -> Database {
    Database::new(home.join(FILE), SCHEMA, VERSION)
}

pub fn index_days(home: &Path) -> Result<()> {
    let sql = "CREATE INDEX IF NOT EXISTS request_cost ON request (project, at_ms, nano_usd)
        WHERE charge IS NOT NULL AND charge IS NOT '\"refused\"'";
    store(home).change(|db| Ok(db.execute_batch(sql)?))
}

pub fn due(home: &Path) -> Result<Vec<Sent>> {
    due_at(home, now_ms()?)
}

pub(super) fn due_at(home: &Path, now: u64) -> Result<Vec<Sent>> {
    let sql = format!("{SENT} charge IS NULL AND coalesce(next_ms, closes_ms) <= ?1 ORDER BY id");
    let due: Vec<Sent> = store(home).read(&sql, [now])?;
    assert!(due.len() <= OPEN_MAX);
    assert!(due.windows(2).all(|pair| pair[0].id < pair[1].id));
    assert!(due.iter().all(|sent| sent.charge.is_none()));
    Ok(due)
}

pub fn spent(home: &Path, project: &str, now: u64, runs: &[u64]) -> Result<[Spent; 2]> {
    assert!(!project.is_empty());
    assert!(runs.iter().all(|id| *id > 0));
    let sql = "WITH bills AS (
            SELECT run, at_ms, coalesce(nano_usd, ?4) AS cost
            FROM request INDEXED BY request_cost WHERE project = ?1
                AND at_ms > ?2 AND at_ms <= ?3 AND charge IS NOT NULL
                AND charge IS NOT '\"refused\"'
            UNION ALL SELECT run, at_ms, ?5 FROM request INDEXED BY request_open
                WHERE project = ?1 AND charge IS NULL AND at_ms > ?2 AND at_ms <= ?3
        ), costs AS (
            SELECT cost, at_ms > ?6 AS recent,
                run IN (SELECT value FROM json_each(?7)) AS own
            FROM bills
        ) SELECT json_array(coalesce(sum(cost) FILTER (WHERE recent AND own), 0),
            coalesce(sum(cost) FILTER (WHERE recent), 0),
            coalesce(sum(cost) FILTER (WHERE own), 0),
            coalesce(sum(cost), 0)) FROM costs";
    let params = (
        project,
        now.saturating_sub(DAY_MS),
        now,
        LOST_NANO_USD,
        HOLD_NANO_USD,
        now.saturating_sub(PERIOD_MS),
        serde_json::to_string(runs)?,
    );
    let mut totals = store(home).read::<[u64; 4]>(sql, params)?;
    let [own, total, daily, all] = totals.pop().unwrap_or_default();
    assert!(own <= daily && total <= all);
    assert!(own <= total && daily <= all);
    Ok([
        Spent { own, total },
        Spent {
            own: daily,
            total: all,
        },
    ])
}

pub fn spent_today(home: &Path, project: &str) -> Result<f64> {
    let (total, paid) = project_today(home, project)?;
    assert!(total >= paid);
    assert!(paid >= 0.0);
    Ok(total)
}

pub fn project_today(home: &Path, project: &str) -> Result<(f64, f64)> {
    let now = now_ms()?;
    let start = now - now % DAY_MS;
    assert!(!project.is_empty());
    assert!(start.is_multiple_of(DAY_MS));
    assert!(start <= now && now < start + DAY_MS);
    let (paid, open) = charges(home, project, start, start + DAY_MS - 1)?;
    Ok((
        (paid + open * HOLD_NANO_USD) as f64 / 1e9,
        paid as f64 / 1e9,
    ))
}

fn charges(home: &Path, project: &str, first: u64, last: u64) -> Result<(u64, u64)> {
    assert!(first <= last);
    assert!(last - first < DAY_MS);
    let sql = "SELECT json_array(coalesce(sum(coalesce(nano_usd, ?4)), 0),
            (SELECT count(*) FROM request INDEXED BY request_open
             WHERE project = ?1 AND charge IS NULL))
        FROM request INDEXED BY request_cost
        WHERE project = ?1 AND at_ms >= ?2 AND at_ms <= ?3
          AND charge IS NOT NULL AND charge IS NOT '\"refused\"'";
    let params = (project, first, last, LOST_NANO_USD);
    let mut total = store(home).read::<(u64, u64)>(sql, params)?;
    assert!(total.len() <= 1);
    let (paid, open) = total.pop().context("missing request ledger")?;
    assert!(open <= OPEN_MAX as u64);
    Ok((paid, open))
}

pub(crate) fn keys(home: &Path) -> Result<Vec<String>> {
    let keys = Vec::from_iter(limits(home)?.into_keys());
    assert!(!keys.is_empty());
    assert!(keys.iter().all(|key| key.starts_with(MODEL_KEY)));
    Ok(keys)
}

fn limits(home: &Path) -> Result<Limits> {
    let mut limits: Limits = settings::read(home, LIMIT)?;
    if limits.is_empty() {
        limits.insert(MODEL_KEY.to_owned(), Limit::default());
    }
    ensure!(
        limits.len() <= KEYS_MAX,
        "{LIMIT} names over {KEYS_MAX} keys"
    );
    for (key, limit) in &limits {
        let is_name = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        ensure!(
            key.starts_with(MODEL_KEY) && key.bytes().all(is_name),
            "{key} in {LIMIT} must be a variable whose name begins with {MODEL_KEY}"
        );
        ensure!(
            limit
                .usd_per_day
                .is_none_or(|usd| (RUN_USD..=USD_DAY_MAX).contains(&usd)),
            "usd_per_day of {key} in {LIMIT} must be {RUN_USD} to {USD_DAY_MAX}"
        );
        ensure!(
            limit
                .requests_at_once
                .is_none_or(|most| (1..=FLYING_MAX).contains(&most)),
            "requests_at_once of {key} in {LIMIT} must be 1 to {FLYING_MAX}"
        );
    }
    assert!(!limits.is_empty());
    assert!(limits.len() <= KEYS_MAX);
    Ok(limits)
}

pub(super) fn change<T>(
    home: &Path,
    clock: impl FnOnce() -> Result<u64>,
    work: impl FnOnce(&mut Books<'_>) -> Result<T>,
) -> Result<T> {
    store(home).change(|db| {
        let mut books = Books::open(db, home, clock()?)?;
        let known = books.accounts.clone();
        let done = work(&mut books)?;
        let open = open_requests(db)?;
        assert!(books.accounts.keys().eq(known.keys()));
        for (key, account) in &books.accounts {
            assert!(account.jar.at_ms >= known[key].jar.at_ms);
            assert_eq!(account.today.unconfirmed_calls, count(&open, key));
            if *account != known[key] {
                books.save(key, account)?;
            }
        }
        Ok(done)
    })
}

fn open_requests(db: &Saving<'_>) -> Result<Vec<String>> {
    let sql = "SELECT json_quote(key) FROM request WHERE charge IS NULL";
    let open: Vec<String> = rows(db, sql, ())?;
    ensure!(open.len() <= OPEN_MAX, "too many open requests");
    assert!(open.iter().all(|key| !key.is_empty()));
    assert!(u32::try_from(open.len()).is_ok());
    Ok(open)
}

fn count(keys: &[String], key: &str) -> u32 {
    assert!(keys.len() <= OPEN_MAX);
    assert!(!key.is_empty());
    keys.iter().filter(|other| *other == key).count() as u32
}

fn saved(db: &Saving<'_>, key: &str) -> Result<Option<Account>> {
    let sql = "SELECT json_set(record, '$.today.unconfirmed_calls',
            (SELECT count(*) FROM request INDEXED BY request_open
                WHERE charge IS NULL AND key = ?1))
        FROM account WHERE key = ?1";
    let mut saved: Vec<Account> = rows(db, sql, [key]).context("invalid budget")?;
    assert!(!key.is_empty());
    assert!(saved.len() <= 1);
    for account in &mut saved {
        let left_usd = account.jar.left_usd + held_usd(db, key, account)?;
        account.jar.left_usd = left_usd.min(account.jar.cap_usd);
    }
    Ok(saved.pop())
}

fn held_usd(db: &Saving<'_>, key: &str, account: &Account) -> Result<f64> {
    let sql = "SELECT json_quote(count(*)) FROM request INDEXED BY request_open
        WHERE charge IS NULL AND key = ?1 AND (?2 OR refusals = ?3)";
    let is_whole = account.last_refusal != Some(Refusal::Allowance);
    let held: Vec<u32> = rows(db, sql, (key, is_whole, account.today.refusals))?;
    assert_eq!(held.len(), 1);
    assert!(held[0] <= account.today.unconfirmed_calls);
    Ok(f64::from(held[0]) * HUNT_USD)
}

impl<'a> Books<'a> {
    fn open(db: &'a Saving<'a>, home: &Path, now: u64) -> Result<Self> {
        let limits = limits(home)?;
        let mut accounts = Accounts::new();
        for (key, limit) in &limits {
            let mut account = saved(db, key)?.unwrap_or_else(|| Account::new(now));
            account.limit(limit.usd_per_day.unwrap_or(DAY_USD), limit.at_once());
            let marker = home.join(format!("provider-paced-{key}"));
            account.provider_paced = marker.try_exists()? && {
                let info = marker.symlink_metadata()?;
                info.is_file() && info.len() == 0
            };
            ensure!(account.valid(), "invalid budget state");
            account.advance(now);
            assert!(account.valid());
            assert!(account.resting || account.provider_paced || account.jar.left_usd >= RUN_USD);
            assert_eq!(account.flights as usize, limit.at_once());
            accounts.insert(key.clone(), account);
        }
        assert_eq!(accounts.len(), limits.len());
        Ok(Self { db, accounts, now })
    }

    fn save(&self, key: &str, account: &Account) -> Result<()> {
        assert!(!key.is_empty());
        ensure!(account.valid(), "invalid budget state");
        assert!(account.width() <= account.flights as usize);
        let mut kept = *account;
        kept.jar.left_usd -= held_usd(self.db, key, account)?;
        let record = record(&kept, RECORD_BYTES_MAX)?;
        let sql = "INSERT INTO account VALUES (?1, ?2)
            ON CONFLICT (key) DO UPDATE SET record = excluded.record";
        assert_eq!(self.db.execute(sql, (key, record))?, 1);
        Ok(())
    }

    pub(crate) fn wait_ms(&self, local: &Accounts) -> Result<u64> {
        let (wait_ms, key) = self.pick(None, |key| local.contains_key(key))?;
        assert!(self.accounts.contains_key(&key));
        assert!(wait_ms >= self.accounts[&key].call_wait_ms(self.now));
        Ok(wait_ms)
    }

    fn outstanding(&self) -> Result<Vec<Outstanding>> {
        let sql = "SELECT json_object('key', key,
            'flying', json(iif(next_ms IS NULL AND closes_ms > ?1, 'true', 'false')),
            'unassigned', json(iif(run IS NULL, 'true', 'false')))
            FROM request INDEXED BY request_open WHERE charge IS NULL LIMIT ?2";
        let open: Vec<Outstanding> = rows(self.db, sql, (self.now, OPEN_MAX + 1))?;
        ensure!(open.len() <= OPEN_MAX, "too many open requests");
        assert!(open.iter().all(|request| !request.key.is_empty()));
        Ok(open)
    }

    pub(super) fn supply(&self, room: usize, eligible: impl Fn(&str) -> bool) -> Result<Supply> {
        let open = self.outstanding()?;
        let slots = OPEN_MAX - open.len();
        let mut total = Supply::default();
        for (key, account) in &self.accounts {
            if !eligible(key) {
                continue;
            }
            let requests = open.iter().filter(|call| call.key == *key);
            let held = account.today.unconfirmed_calls as usize;
            assert_eq!(requests.clone().count(), held);
            let active = requests.filter(|call| call.flying);
            let unassigned = active.clone().filter(|call| call.unassigned).count();
            let flying = active.count();
            let plan = account.supply(self.now, flying, unassigned);
            assert!(plan.worker_ceiling <= plan.sandbox_starts + flying - unassigned);
            total.inference_starts += plan.inference_starts;
            total.sandbox_starts += plan.sandbox_starts;
            total.worker_ceiling += plan.worker_ceiling;
        }
        let assigned = total.worker_ceiling - total.sandbox_starts;
        total.inference_starts = total.inference_starts.min(slots);
        total.sandbox_starts = total.sandbox_starts.min(slots).min(room);
        total.worker_ceiling = (assigned + total.sandbox_starts).min(room);
        assert!(open.len() + total.inference_starts <= OPEN_MAX);
        assert!(total.worker_ceiling <= room);
        assert!(total.sandbox_starts <= total.worker_ceiling);
        assert!(total.sandbox_starts <= total.inference_starts);
        Ok(total)
    }

    fn pick(&self, last: Option<Last>, local: impl Fn(&str) -> bool) -> Result<(u64, String)> {
        let open = self.outstanding()?;
        let available = self.accounts.iter().filter(|(key, _)| local(key));
        let ways = available.map(|(key, account)| {
            let at_once = account.flights as usize;
            let active = open.iter().filter(|call| call.key == *key && call.flying);
            let sent = active.count();
            let full_ms = if sent < at_once { 0 } else { BLOCKED_MS };
            let wait_ms = account.call_wait_ms(self.now).max(full_ms);
            let share = sent * FLYING_MAX / at_once;
            let last = last.as_ref();
            let away = last.is_some_and(|last| last.preferred.as_ref() != Some(key));
            let refused = last.is_some_and(|last| last.is_refused && last.key == *key);
            let moved = last.is_some_and(|last| last.key != *key);
            (wait_ms, account.resting, refused, away, moved, share, key)
        });
        let (wait_ms, .., key) = ways.min().context("no key")?;
        assert!(wait_ms >= self.accounts[key].call_wait_ms(self.now));
        Ok((wait_ms, key.clone()))
    }

    pub(super) fn send(
        &mut self,
        model: &str,
        origin: Option<&Origin>,
        last_request: Option<u64>,
        local: impl Fn(&str) -> bool,
    ) -> Result<Result<Sent, u64>> {
        let project = origin.map(|origin| origin.project.as_str());
        let run = origin.map(|origin| origin.run);
        let sql = "SELECT json(next_ms) FROM request
            WHERE charge IS NULL AND next_ms IS NOT NULL AND project IS ?1 AND run IS ?2";
        let unknown: Vec<u64> = rows(self.db, sql, (project, run))?;
        assert!(unknown.len() <= OPEN_MAX);
        let looks = unknown.into_iter();
        let look_ms = looks.map(|next| next.saturating_sub(self.now).max(BLOCKED_MS));
        let sql = "SELECT json_object('key', key,
                'preferred', (SELECT key FROM request
                    WHERE id = ?4 AND project IS ?1 AND run IS ?2 AND model = ?3),
                'is_refused', json(iif(charge = '\"refused\"', 'true', 'false')))
            FROM request WHERE project IS ?1 AND run IS ?2 AND model = ?3
            ORDER BY id DESC LIMIT 1";
        let last = rows(self.db, sql, (project, run, model, last_request))?.pop();
        let (free_ms, key) = self.pick(last, local)?;
        let wait_ms = free_ms.max(look_ms.max().unwrap_or_default());
        if wait_ms > 0 {
            return Ok(Err(wait_ms));
        }
        let is_full = open_requests(self.db)?.len() >= OPEN_MAX;
        ensure!(!is_full, BudgetStop("too many requests without an answer"));
        let account = self.accounts.get_mut(&key).context("no key")?;
        let mut sent = account.send(&key, model, self.now);
        let sql = "INSERT INTO request
              (key, project, run, attempt, model, refusals, at_ms, closes_ms)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
        let attempt = origin.map(|origin| origin.attempt);
        let row = (
            &sent.key,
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
            WHERE id <= ?1 AND charge IS NOT NULL AND (entered OR run IS NULL)";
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

    pub(super) fn assigned(&self, project: &str, asking: &BTreeSet<u64>) -> Result<usize> {
        assert!(!project.is_empty());
        let sql = "SELECT DISTINCT json_quote(run) FROM request INDEXED BY request_open
            WHERE charge IS NULL AND next_ms IS NULL AND closes_ms > ?1 AND project = ?2";
        let runs: Vec<u64> = rows(self.db, sql, (self.now, project))?;
        assert!(runs.len() <= OPEN_MAX);
        let workers = runs.iter().filter(|run| asking.contains(run)).count();
        assert!(workers <= asking.len());
        Ok(workers)
    }

    pub(super) fn runs_elsewhere(&self, project: &str) -> Result<usize> {
        assert!(!project.is_empty());
        let sql = "SELECT json_quote(max(id)) FROM request INDEXED BY request_open
            WHERE charge IS NULL AND next_ms IS NULL AND closes_ms > ?1 AND project <> ?2
            GROUP BY project, run";
        let runs: Vec<u64> = rows(self.db, sql, (self.now, project))?;
        assert!(runs.len() <= OPEN_MAX);
        Ok(runs.len())
    }

    pub(super) fn cut_off(&self, project: &str, others: &BTreeSet<u64>) -> Result<usize> {
        assert!(!project.is_empty());
        let sql = "UPDATE request SET next_ms = ?2 + ?3
            WHERE project = ?1 AND charge IS NULL AND next_ms IS NULL
              AND run NOT IN (SELECT value FROM json_each(?4))";
        let others = serde_json::to_string(others)?;
        let cut = self
            .db
            .execute(sql, (project, self.now, LISTED_MS, others))?;
        assert!(cut <= OPEN_MAX);
        Ok(cut)
    }

    pub(super) fn sent(&self, id: u64) -> Result<Sent> {
        assert!(id > 0);
        let mut found = rows(self.db, &format!("{SENT} id = ?1"), [id])?;
        assert!(found.len() <= 1);
        found.pop().context("missing request")
    }

    pub(super) fn near(&self, sent: &Sent) -> Result<Vec<Sent>> {
        let reach_ms = GROUP_MS + LISTED_MS;
        let sql =
            format!("{SENT} key = ?1 AND model = ?2 AND id <> ?3 AND at_ms BETWEEN ?4 AND ?5");
        let (from_ms, to_ms) = (sent.at_ms.saturating_sub(reach_ms), sent.at_ms + reach_ms);
        let near: Vec<Sent> = rows(
            self.db,
            &sql,
            (&sent.key, &sent.model, sent.id, from_ms, to_ms),
        )?;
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

    fn retired(&self, key: &str) -> Result<Option<Account>> {
        assert!(!key.is_empty());
        if self.accounts.contains_key(key) {
            return Ok(None);
        }
        let mut account = saved(self.db, key)?;
        if let Some(account) = &mut account {
            account.limit((account.jar.cap_usd * 24.0).min(USD_DAY_MAX), AT_ONCE);
            assert!(account.valid());
        }
        Ok(account)
    }

    pub(crate) fn settle(&mut self, sent: &Sent, charge: &Charge) -> Result<()> {
        let mut retired = self.retired(&sent.key)?;
        let sql = "UPDATE request
            SET charge = ?2, settled_ms = ?3, ended_ms = coalesce(ended_ms, ?3), entered = ?4
            WHERE id = ?1 AND charge IS NULL";
        let record = record(charge, RECORD_BYTES_MAX)?;
        let is_free = *charge == Charge::Refused;
        let settled = self.db.execute(sql, (sent.id, record, self.now, is_free))?;
        assert!(settled <= 1);
        if settled == 0 {
            return Ok(());
        }
        if let Some(account) = retired.as_mut().or(self.accounts.get_mut(&sent.key)) {
            account.settle_request(sent, charge, self.now);
            assert!(account.valid());
        }
        retired.map_or(Ok(()), |account| self.save(&sent.key, &account))
    }
}
