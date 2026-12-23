use crate::settings;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;
use symbiote_core::pace::{Account, Daily, Jar, RUN_USD, Refusal, USD_DAY};
use symbiote_engine::atomic;

const LEDGER: &str = "pace.json";
const LEDGER_BYTES_MAX: u64 = 4096;
const LIMIT: &str = "budget.json";
const DAY_USD: f64 = 5.0;
const _: () = {
    assert!(DAY_USD >= RUN_USD);
    assert!(DAY_USD <= USD_DAY);
    assert!(LEDGER_BYTES_MAX < u64::MAX);
    assert!(LEDGER_BYTES_MAX <= usize::MAX as u64);
};

pub(super) fn read(home: &Path, now: u64) -> Result<Account> {
    let mut account = match File::open(home.join(LEDGER)) {
        Ok(file) => {
            ensure!(
                file.metadata()?.len() <= LEDGER_BYTES_MAX,
                "oversized budget"
            );
            let mut data = Vec::new();
            file.take(LEDGER_BYTES_MAX + 1).read_to_end(&mut data)?;
            ensure!(data.len() as u64 <= LEDGER_BYTES_MAX, "oversized budget");
            decode(&data).context("invalid budget")?
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Account::new(now),
        Err(e) => return Err(e.into()),
    };
    let limit: Limit = settings::read(home, LIMIT)?;
    account.day_usd = limit.usd_per_day.unwrap_or(DAY_USD);
    ensure!(
        (RUN_USD..=USD_DAY).contains(&account.day_usd),
        "usd_per_day in {LIMIT} must be {RUN_USD} to {USD_DAY}"
    );
    ensure!(account.valid(), "invalid budget state");
    let saved_ms = account.jar.at_ms;
    account.advance(now);
    assert_eq!(account.jar.at_ms, saved_ms.max(now));
    assert!(account.valid());
    if !account.resting {
        assert!(account.jar.left_usd >= RUN_USD);
    }
    Ok(account)
}

pub(super) fn save(home: &Path, account: &Account) -> Result<()> {
    ensure!(account.valid(), "invalid budget state");
    assert!(account.jar.left_usd <= account.jar.cap_usd);
    assert!(account.width() <= account.flights as usize);
    let data = serde_json::to_vec(&Ledger(*account))?;
    ensure!(data.len() as u64 <= LEDGER_BYTES_MAX, "oversized budget");
    atomic(home, LEDGER, &data)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    usd_per_day: Option<f64>,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct Ledger(#[serde(with = "Fields")] Account);

#[derive(Serialize, Deserialize)]
#[serde(remote = "Account", deny_unknown_fields)]
struct Fields {
    #[serde(default = "initial_flights")]
    flights: u32,
    #[serde(default)]
    cooldown_ms: u64,
    jar: Jar,
    today: Daily,
    resting: bool,
    retry_ms: u64,
    #[serde(rename = "boat_resume_ms", alias = "sandbox_resume_ms")]
    sandbox_resume_ms: u64,
    last_refusal: Option<Refusal>,
    #[serde(skip, default = "symbiote_core::pace::full_day")]
    day_usd: f64,
}

fn initial_flights() -> u32 {
    Account::new(0).flights
}

fn decode(data: &[u8]) -> Result<Account> {
    assert!(data.len() as u64 <= LEDGER_BYTES_MAX);
    let Ledger(account) = serde_json::from_slice(data)?;
    Ok(account)
}
