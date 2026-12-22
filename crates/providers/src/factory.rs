use crate::advisory::{self, osv::Osv};
use crate::boat::Boat;
use crate::boundless::{Boundless, check_key};
use crate::budget::{self, Pace};
use crate::e2b::E2b;
use crate::sandbox::{Availability, Capacity, Sandbox, Unavailable};
use crate::{ModelProvider, Team};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;
use symbiote_core::advisory::AdvisoryRecord;
use symbiote_engine::advisory::{AdvisoryLedger, Reachability, Verdict, scan};
use symbiote_engine::{Plan, Repo, Runtime, Snapshot, Workers, bounded, storage_home};

pub const ADVISORIES_HELP: &str =
    "Scan locked dependencies against OSV advisories (cached by lockfile hash)";
pub const REFRESH_HELP: &str = "Bypass lockfile hash cache and re-query OSV";
pub const LOGIN_HELP: &str =
    "Check that BOUNDLESS_API_KEY is set and log in to the sandbox provider";
pub const BUDGET_HELP: &str = "Show estimated model allowance and sandbox provider capacity";

const SANDBOX_CONFIG_FILE: &str = "sandbox.json";
const SANDBOX_CONFIG_BYTES_MAX: usize = 4096;

const _: () = {
    assert!(!SANDBOX_CONFIG_FILE.is_empty());
    assert!(SANDBOX_CONFIG_BYTES_MAX > 0);
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SandboxConfig {
    provider: Option<String>,
    template: Option<String>,
    concurrency: Option<usize>,
}

enum SelectedSandbox {
    Boat(Boat),
    E2b(E2b),
    Invalid(String),
}

impl Sandbox for SelectedSandbox {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        match self {
            Self::Boat(provider) => provider.run(root),
            Self::E2b(provider) => provider.run(root),
            Self::Invalid(message) => {
                assert!(!message.is_empty());
                Err(anyhow::anyhow!("{message}").context(Unavailable("sandbox_unavailable")))
            }
        }
    }
}

impl Capacity for SelectedSandbox {
    fn name(&self) -> &'static str {
        match self {
            Self::Boat(provider) => provider.name(),
            Self::E2b(provider) => provider.name(),
            Self::Invalid(_) => "sandbox",
        }
    }

    fn unavailable(&self) -> Unavailable {
        match self {
            Self::Boat(provider) => provider.unavailable(),
            Self::E2b(provider) => provider.unavailable(),
            Self::Invalid(_) => Unavailable("sandbox_unavailable"),
        }
    }

    fn available(&self) -> Result<Availability> {
        match self {
            Self::Boat(provider) => provider.available(),
            Self::E2b(provider) => provider.available(),
            Self::Invalid(message) => {
                assert!(!message.is_empty());
                bail!("{message}")
            }
        }
    }
}

pub enum Purpose {
    Round,
    FollowUp,
}

pub fn workers(pace: &Pace, purpose: Purpose, stop: fn() -> bool) -> Result<impl Workers + '_> {
    Ok(Team {
        model: model(pace, purpose, stop)?,
        sandbox: selected_sandbox()?,
    })
}

fn model(pace: &Pace, purpose: Purpose, stop: fn() -> bool) -> Result<impl ModelProvider + '_> {
    match purpose {
        Purpose::Round => Boundless::from_env(pace, stop),
        Purpose::FollowUp => Boundless::for_follow_up(pace, stop),
    }
}

pub fn sandbox() -> impl Sandbox {
    match selected_sandbox() {
        Ok(selected) => selected,
        Err(error) => SelectedSandbox::Invalid(format!("{error:#}")),
    }
}

pub fn pace() -> Result<Pace> {
    Pace::acquire(selected_sandbox()?)
}

pub fn login() -> Result<()> {
    check_key()?;
    match selected_sandbox()? {
        SelectedSandbox::Boat(_) => Boat::login(),
        SelectedSandbox::E2b(_) => E2b::login(),
        SelectedSandbox::Invalid(message) => bail!("{message}"),
    }
}

pub fn budget() -> Result<Value> {
    let selected = selected_sandbox()?;
    budget::status(&selected, "boundless")
}

fn selected_sandbox() -> Result<SelectedSandbox> {
    let mut config = read_sandbox_config()?;
    if let Ok(value) = std::env::var("SYMBIOTE_SANDBOX")
        && !value.is_empty()
    {
        config.provider = Some(value);
    }
    if let Ok(value) = std::env::var("SYMBIOTE_E2B_TEMPLATE")
        && !value.is_empty()
    {
        config.template = Some(value);
    }
    if let Ok(value) = std::env::var("SYMBIOTE_E2B_CONCURRENCY")
        && !value.is_empty()
    {
        let parsed: usize = value.parse().context("invalid SYMBIOTE_E2B_CONCURRENCY")?;
        config.concurrency = Some(parsed);
    }
    let provider = config.provider.as_deref().unwrap_or("e2b");
    assert!(!provider.is_empty());
    match provider {
        "e2b" => Ok(SelectedSandbox::E2b(E2b::new(
            config.template,
            config.concurrency,
        )?)),
        "boat" => Ok(SelectedSandbox::Boat(Boat)),
        other => bail!("unsupported sandbox provider {other}"),
    }
}

fn read_sandbox_config() -> Result<SandboxConfig> {
    let path = storage_home()?.join(SANDBOX_CONFIG_FILE);
    if !path.try_exists()? {
        return Ok(SandboxConfig::default());
    }
    ensure!(path.symlink_metadata()?.is_file(), "invalid sandbox config");
    let raw = bounded(&path, SANDBOX_CONFIG_BYTES_MAX).context("oversized sandbox config")?;
    assert!(raw.len() <= SANDBOX_CONFIG_BYTES_MAX);
    serde_json::from_slice(&raw).context("invalid sandbox config")
}

pub fn advisories(
    repo: &Repo,
    runtime: Option<Runtime>,
    check: bool,
    force: bool,
    stop: fn() -> bool,
) -> Result<AdvisoryLedger> {
    let mut review = Review(stop);
    let assessor = if check {
        Some(&mut review as &mut dyn Reachability)
    } else {
        None
    };
    scan(repo, &mut Osv, assessor, runtime, force)
}

struct Review(fn() -> bool);

impl Reachability for Review {
    fn assess(
        &mut self,
        items: &[AdvisoryRecord],
        plan: &Plan,
        snapshot: &Snapshot,
    ) -> Result<Vec<Verdict>> {
        let pace = Pace::inference()?;
        let mut model = model(&pace, Purpose::FollowUp, self.0)?;
        let result = advisory::assess(&mut model, items, plan, snapshot);
        pace.finish()?;
        result
    }
}
