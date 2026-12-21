use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::{Action, Outcome, Reply, Step};
use symbiote_engine::{Controller, Event, Options, Plan, RUNNER, Repo, Snapshot, Workers, process};
use symbiote_providers::{Model, Sandbox, Team};
use tempfile::tempdir;

use crate::samples::{Sample, sample};
use symbiote_engine::{Access, Runtime, connect};

struct Script {
    case: Sample,
    calls: usize,
    first: String,
}

impl Model for Script {
    fn complete(&mut self, request: Value) -> Result<Value> {
        let model = request["model"].as_str().context("missing model")?;
        if self.calls == 0 {
            self.first = model.into();
        }
        ensure!(
            (model == self.first) == self.calls.is_multiple_of(2),
            "missing independent review"
        );
        let payload: Value = serde_json::from_str(
            request["messages"][1]["content"]
                .as_str()
                .context("missing payload")?,
        )?;
        if let Some(choices) = payload.as_array() {
            ensure!(
                choices.len() == 2
                    && choices
                        .iter()
                        .all(|c| c.get("sources").is_some() && c.get("manifest").is_some()),
                "invalid selection"
            );
            return Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":json!({"runtime":self.case.runtime}).to_string()}}]}),
            );
        }
        ensure!(
            payload["runtime"] == json!(self.case.runtime) && payload["path"] == self.case.path,
            "wrong discovery"
        );
        let answer = match self.calls {
            0 => {
                json!({"finding":{"title":"clampToMaximum returns the larger input","probe":self.case.probe}})
            }
            1 | 3 => json!({"approve":true}),
            2 => json!({"before":self.case.before,"after":self.case.after}),
            _ => bail!("duplicate call"),
        };
        self.calls += 1;
        Ok(json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}))
    }
}

struct Disposable {
    case: Sample,
    cache: tempfile::TempDir,
}
impl Sandbox for Disposable {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        let fresh = tempdir()?;
        ensure!(!root.join(".env").exists(), "untracked input copied");
        for name in [self.case.path, self.case.manifest, RUNNER] {
            fs::create_dir_all(fresh.path().join(name).parent().context("path")?)?;
            fs::copy(root.join(name), fresh.path().join(name))?;
        }
        let path = std::env::var_os("PATH").context("PATH missing")?;
        let rustup = std::env::var_os("RUSTUP_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                    .join(".rustup")
            });
        process::run(
            Command::new("python3")
                .arg("-I")
                .arg(RUNNER)
                .current_dir(fresh.path())
                .env_clear()
                .env("PATH", path)
                .env("HOME", self.cache.path())
                .env("SYMBIOTE_OFFLINE", "1")
                .env("GOPROXY", "off")
                .env("GOTOOLCHAIN", "local")
                .env("GOCACHE", self.cache.path().join("gocache"))
                .env("RUSTUP_HOME", rustup)
                .env("CARGO_NET_OFFLINE", "true")
                .env("GIT_CONFIG_NOSYSTEM", "1"),
            vec![],
            128 * 1024,
            180,
        )
    }
}

struct Cut;
impl Workers for Cut {
    fn execute(&mut self, _: &Step, _: &Plan, _: &Snapshot) -> Result<Reply> {
        bail!("interrupted")
    }
}

fn init(root: &Path, case: Sample) -> Result<Repo> {
    process::run(
        Command::new("git")
            .current_dir(root)
            .args(["init", "-q", "--template=", "-b", "main"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE"),
        vec![],
        1024,
        10,
    )?;
    let repo = Repo::open(root)?;
    ensure!(
        repo.root.canonicalize()? == root.canonicalize()?,
        "wrong fixture path"
    );
    repo.git(&["config", "user.name", "Symbiote"])?;
    repo.git(&["config", "user.email", "fixture@localhost"])?;
    fs::create_dir_all(root.join(case.path).parent().context("source")?)?;
    fs::write(root.join(case.manifest), case.metadata)?;
    fs::write(root.join(case.path), case.source)?;
    repo.git(&["add", "-f", "--", case.path, case.manifest])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"])?;
    Ok(repo)
}

#[derive(Serialize, Debug)]
pub struct Replay {
    runtime: Runtime,
    actions: Vec<Action>,
    interrupted: bool,
    stale_blocked: bool,
    remote_refresh: bool,
    #[cfg(unix)]
    agent_decisions: usize,
    landed: bool,
}

fn script(case: Sample) -> Result<Team<Script, Disposable>> {
    Ok(Team {
        model: Script {
            case,
            calls: 0,
            first: String::new(),
        },
        sandbox: Disposable {
            case,
            cache: tempdir()?,
        },
    })
}

#[cfg(unix)]
fn consultation() -> Result<usize> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let agent = repo.state_dir.join("agent");
    fs::create_dir_all(&repo.state_dir)?;
    let template = include_str!("../../../examples/hold");
    let mut replies = 0;
    for (decision, expected) in [
        ("hold", Outcome::Ready),
        ("decline", Outcome::Declined),
        ("land", Outcome::Landed),
    ] {
        let adapter = template.replace("\"hold\"", &format!("\"{decision}\""));
        fs::write(&agent, adapter)?;
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
        let mut events = vec![];
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                runtime: None,
                agent: Some(&agent),
                day: 7,
                rounds_per_day: 3,
                auto_land: true,
                stop: || false,
            },
            emit: &mut |event| {
                if let Event::Dispatch { action, .. } = event {
                    events.push(action);
                }
            },
        };
        let record = controller
            .round(&mut script(case)?)?
            .context("expected a proposal")?;
        ensure!(record.outcome == expected, "incorrect agent decision");
        ensure!(events.contains(&Action::Consult), "agent skipped");
        ensure!(
            events.contains(&Action::Baseline) == (replies == 0),
            "baseline cache"
        );
        let commit = record.ticket.proposal.context("missing proposal")?.commit;
        ensure!(
            (repo.base()?.head == commit) == (expected == Outcome::Landed),
            "unexpected merge"
        );
        replies += 1;
    }
    Ok(replies)
}

pub fn replay(runtime: Runtime) -> Result<Replay> {
    let case = sample(runtime);
    let command = match runtime {
        Runtime::Python | Runtime::Custom => "python3",
        Runtime::Rust => "cargo",
        Runtime::Node => "node",
        Runtime::Go => "go",
        Runtime::Zig => "zig",
        Runtime::Bun => "bun",
    };
    process::run(
        Command::new(command).arg(if matches!(runtime, Runtime::Go | Runtime::Zig) {
            "version"
        } else {
            "--version"
        }),
        vec![],
        4096,
        10,
    )
    .with_context(|| format!("install {command} for this fixture"))?;
    let dir = tempdir()?;
    let root = dir.path();
    let repo = init(root, case)?;
    let base = repo.base()?;
    let mut actions = vec![];
    let mut emit = |event| {
        if let Event::Dispatch { action, .. } = event {
            actions.push(action)
        }
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            runtime: None,
            day: 1,
            rounds_per_day: 2,
            auto_land: true,
            agent: None,
            stop: || false,
        },
        emit: &mut emit,
    };
    ensure!(ctl.round(&mut Cut).is_err(), "missed interruption");
    let interrupted = repo.state()?.active.context("missing interruption")?;
    ensure!(
        interrupted.action == Action::Baseline && interrupted.ticket.id == 1,
        "lost intent"
    );
    ensure!(
        ctl.round(&mut Cut).is_err() && repo.state()?.sequence == 1,
        "duplicated work"
    );
    repo.acknowledge(1)?;
    fs::write(root.join(".env"), "fixture")?;
    let mut workers = script(case)?;
    let record = ctl.round(&mut workers)?.context("missing round")?;
    ensure!(
        record.outcome == Outcome::Ready,
        "expected a branch, got {:?}",
        record.outcome
    );
    ensure!(ctl.round(&mut workers)?.is_none(), "budget overflow");
    ensure!(
        repo.base()? == base && workers.model.calls == 4,
        "dirty checkout modified"
    );
    fs::remove_file(root.join(".env"))?;
    repo.git(&["switch", "-qc", "other"])?;
    ensure!(
        repo.land_run(2).is_err() && repo.base()?.head == base.head,
        "stale landing"
    );
    ensure!(
        repo.state()?.active.is_none(),
        "stale decision blocked the queue"
    );
    repo.git(&["switch", "-q", "main"])?;
    let landed = repo.land_run(2)?;
    ensure!(
        landed.outcome == Outcome::Landed && repo.clean()?,
        "landing failed"
    );
    ensure!(
        fs::read_to_string(root.join(case.path))? == case.source.replace(case.before, case.after),
        "bad patch"
    );
    ensure!(repo.land_run(2).is_err(), "duplicate landing");
    Ok(Replay {
        runtime,
        actions,
        interrupted: true,
        stale_blocked: true,
        remote_refresh: remote_scenario()?,
        #[cfg(unix)]
        agent_decisions: consultation()?,
        landed: true,
    })
}

fn remote_scenario() -> Result<bool> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let origin = init(dir.path(), case)?;
    fs::write(origin.root.join("other.zig"), sample(Runtime::Zig).source)?;
    origin.git(&["add", "-f", "other.zig"])?;
    origin.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "mixed"])?;
    let url = format!("file://{}", origin.root.display());
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = &connected.repo;
    let base = origin.base()?;
    let inventory = repo.discover(None)?;
    ensure!(
        inventory.selection(&repo.state()?).is_none(),
        "ambiguous runtime"
    );
    let mut invalid = script(sample(Runtime::Go))?;
    ensure!(
        invalid.choose(&inventory.choices).is_err(),
        "unexpected runtime accepted"
    );
    let mut events = vec![];
    let mut ctl = Controller {
        repo,
        options: Options {
            runtime: None,
            day: 1,
            rounds_per_day: 1,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                events.push(action)
            }
        },
    };
    let record = ctl
        .round(&mut script(case)?)?
        .context("expected remote round")?;
    ensure!(
        record.outcome == Outcome::Ready && events.first() == Some(&Action::Discover),
        "selection failed"
    );
    ensure!(
        inventory.selection(&repo.state()?) == Some(Runtime::Python),
        "selection cache"
    );
    ensure!(
        origin.base()? == base && origin.git(&["branch", "--list", "symbiote/*"])?.is_empty(),
        "changed remote"
    );
    origin.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "advance",
    ])?;
    ensure!(
        repo.land_run(1).is_err() && repo.base()? == base,
        "upstream moved"
    );
    fs::write(repo.root.join("pending"), "local")?;
    ensure!(
        repo.refresh().is_err() && repo.base()? == base,
        "dirty refresh"
    );
    fs::remove_file(repo.root.join("pending"))?;
    repo.refresh()?;
    ensure!(
        repo.base()? == origin.base()? && repo.land_run(1).is_err(),
        "refresh or stale guard"
    );
    let checkout = repo.root.clone();
    drop(connected);
    ensure!(!checkout.exists(), "temporary clone retained");
    Ok(true)
}
