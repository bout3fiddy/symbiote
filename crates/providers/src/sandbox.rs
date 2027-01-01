use crate::budget::Accounts;
use crate::machine::{self, Machine};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::Path;
use symbiote_core::pace::{DAY_MS, MAX_PERIOD_MS, Month};
use symbiote_core::schedule::{REACHES, Reach, WORKERS_MAX};
pub use symbiote_engine::Unavailable;
use symbiote_engine::{Plan, Snapshot, process};

const PROBES_MAX: usize = 2 * symbiote_core::pile::LISTED_MAX * symbiote_core::REPLAYS;
const OUTPUTS_MAX: usize = PROBES_MAX + symbiote_engine::GUARDS_ALL_MAX;
pub(crate) const OUTPUT_BYTES_MAX: usize = 512 * 1024 + OUTPUTS_MAX * 6 * 12 * 1024;
pub const ARCHIVE_BYTES_MAX: usize = 128 * 1024 * 1024;
const ARCHIVE_TIMEOUT_SECS: u64 = 120;

pub trait Sandbox: Send {
    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>>;
    fn run_for(&mut self, plan: &Plan, root: &Path, reach: Reach) -> Result<Vec<u8>> {
        assert!((reach as usize) < REACHES);
        assert!(!plan.base.head.is_empty());
        self.run(plan, root)
    }
    fn machine(&self) -> &dyn Machine;
    fn prepare(&mut self, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
        assert_eq!(plan.recipe.probe_path, snapshot.probe_path);
        assert!(!plan.target.is_empty());
        Ok(())
    }
}

pub struct Local(pub &'static dyn Machine, pub fn() -> bool);

impl Sandbox for Local {
    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        assert!(root.is_absolute());
        assert!(!plan.base.head.is_empty());
        self.run_for(plan, root, Reach::Whole)
    }

    fn run_for(&mut self, plan: &Plan, root: &Path, reach: Reach) -> Result<Vec<u8>> {
        assert!(root.is_absolute());
        assert!(!plan.base.head.is_empty());
        machine::check(self.machine(), plan, root, reach, self.1)
    }

    fn machine(&self) -> &dyn Machine {
        self.0
    }

    fn prepare(&mut self, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
        assert!(snapshot.path().is_absolute());
        assert_eq!(plan.recipe.probe_path, snapshot.probe_path);
        machine::prepare(self.machine(), plan, snapshot)
    }
}

impl Capacity for Local {
    fn name(&self) -> &'static str {
        "local"
    }

    fn available(&self) -> Result<Availability> {
        let copies = machine::names(self.machine())?.len();
        Ok(Availability {
            parallel_starts: symbiote_engine::places()?,
            blocked: None,
            retry_at_ms: 0,
            monthly: None,
            details: json!({"copies": copies}),
        })
    }
}

pub trait Capacity: Send + Sync {
    fn name(&self) -> &'static str;
    fn available(&self) -> Result<Availability>;
    fn unavailable(&self) -> Unavailable {
        Unavailable("sandbox_unavailable")
    }
}

pub struct Availability {
    pub parallel_starts: usize,
    pub blocked: Option<&'static str>,
    pub retry_at_ms: u64,
    pub monthly: Option<Monthly>,
    pub details: Value,
}

#[derive(Clone, Copy)]
pub struct Monthly {
    pub period: Month,
    pub run_secs: u64,
}

impl Availability {
    pub(crate) fn observe(capacity: &dyn Capacity) -> Result<Self> {
        let report = capacity.available().context(capacity.unavailable())?;
        let now = symbiote_engine::now_ms()?;
        report.validate(now).context(capacity.unavailable())?;
        if report.blocked.is_none() && report.retry_at_ms <= now {
            assert!(report.parallel_starts > 0);
            assert!(report.parallel_starts <= WORKERS_MAX);
        }
        Ok(report)
    }

    pub(crate) fn wait_ms(&self, accounts: &Accounts, now: u64) -> u64 {
        let waits = accounts.values().map(|account| account.hunt_wait_ms(now));
        let wait = waits
            .min()
            .unwrap_or_default()
            .max(self.retry_at_ms.saturating_sub(now));
        assert!(!accounts.is_empty());
        assert!(now.saturating_add(wait) >= self.retry_at_ms);
        wait
    }

    pub(crate) fn room(&self, accounts: &Accounts, now: u64) -> usize {
        let resumes = accounts.values().map(|account| account.sandbox_resume_ms);
        let resume_ms = self.retry_at_ms.max(resumes.min().unwrap_or_default());
        assert!(self.parallel_starts <= WORKERS_MAX);
        if self.blocked.is_some() || resume_ms > now {
            return 0;
        }
        self.parallel_starts
    }

    fn validate(&self, now: u64) -> Result<()> {
        ensure!(self.details.is_object(), "invalid capacity metadata");
        ensure!(
            self.retry_at_ms <= now.saturating_add(MAX_PERIOD_MS),
            "invalid sandbox retry time"
        );
        ensure!(
            self.parallel_starts <= WORKERS_MAX,
            "excessive parallel starts"
        );
        ensure!(
            self.parallel_starts > 0 || self.blocked.is_some() || self.retry_at_ms > now,
            "no sandbox capacity"
        );
        if let Some(Monthly { period, run_secs }) = self.monthly {
            ensure!(
                run_secs > 0 && run_secs <= DAY_MS / 1000,
                "invalid sandbox run duration"
            );
            ensure!(
                (period.start_ms..period.end_ms).contains(&now)
                    && period.end_ms - period.start_ms <= MAX_PERIOD_MS,
                "invalid sandbox billing period"
            );
            ensure!(
                period.hours.is_finite()
                    && period.hours > 0.0
                    && (0.0..=period.hours).contains(&period.left),
                "invalid sandbox hours"
            );
            ensure!(
                period.left * 3600.0 >= run_secs as f64 * self.parallel_starts as f64,
                "sandbox capacity exceeds remaining hours"
            );
        }
        Ok(())
    }
}

pub fn archive(root: &Path) -> Result<Vec<u8>> {
    ensure!(root.is_dir(), "missing snapshot directory");
    let archive = process::run(
        process::tool("tar", |tar| {
            tar.env("COPYFILE_DISABLE", "1")
                .args(["--numeric-owner", "-czf", "-", "-C"])
                .arg(root)
                .arg(".")
        }),
        vec![],
        ARCHIVE_BYTES_MAX,
        ARCHIVE_TIMEOUT_SECS,
    )
    .context("cannot archive snapshot")?;
    assert!(archive.len() <= ARCHIVE_BYTES_MAX);
    ensure!(!archive.is_empty(), "empty snapshot archive");
    Ok(archive)
}
