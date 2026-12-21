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

const SOURCE: &str =
    "export const clampToMaximum = (n: number, limit: number) => Math.max(n, limit)\n";
const PROBE: &str = r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("limit", () => expect(clampToMaximum(12, 9)).toBe(9))"#;

struct Script {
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
        let answer = match self.calls {
            0 => {
                json!({"finding":{"title":"clampToMaximum returns the larger input","probe":PROBE}})
            }
            1 | 3 => json!({"approve":true}),
            2 => json!({"before":"Math.max","after":"Math.min"}),
            _ => bail!("duplicate call"),
        };
        self.calls += 1;
        Ok(json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}))
    }
}

struct Disposable;
impl Sandbox for Disposable {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        let fresh = tempdir()?;
        ensure!(!root.join(".env").exists(), "untracked input copied");
        for name in ["range.ts", "package.json", RUNNER] {
            fs::copy(root.join(name), fresh.path().join(name))?;
        }
        let path = std::env::var_os("PATH").context("PATH missing")?;
        process::run(
            Command::new("python3")
                .arg(RUNNER)
                .current_dir(fresh.path())
                .env_clear()
                .env("PATH", path)
                .env("HOME", fresh.path())
                .env("GIT_CONFIG_NOSYSTEM", "1"),
            vec![],
            128 * 1024,
            60,
        )
    }
}

struct Cut;
impl Workers for Cut {
    fn execute(&mut self, _: &Step, _: &Plan, _: &Snapshot) -> Result<Reply> {
        bail!("interrupted")
    }
}

fn init(root: &Path) -> Result<Repo> {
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
    fs::write(
        root.join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun run range.ts"}}"#,
    )?;
    fs::write(root.join("range.ts"), SOURCE)?;
    repo.git(&["add", "--", "package.json", "range.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"])?;
    Ok(repo)
}

#[derive(Serialize, Debug)]
pub struct Replay {
    actions: Vec<Action>,
    interrupted: bool,
    stale_blocked: bool,
    #[cfg(unix)]
    agent_decisions: usize,
    landed: bool,
}

fn script() -> Team<Script, Disposable> {
    Team {
        model: Script {
            calls: 0,
            first: String::new(),
        },
        sandbox: Disposable,
    }
}

#[cfg(unix)]
fn consultation() -> Result<usize> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let repo = init(dir.path())?;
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
            .round(&mut script())?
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

pub fn replay() -> Result<Replay> {
    process::run(Command::new("bun").arg("--version"), vec![], 1024, 5)
        .context("install Bun for --fixture")?;
    let dir = tempdir()?;
    let root = dir.path();
    let repo = init(root)?;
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
    let mut workers = script();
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
        fs::read_to_string(root.join("range.ts"))? == SOURCE.replace("Math.max", "Math.min"),
        "bad patch"
    );
    ensure!(repo.land_run(2).is_err(), "duplicate landing");
    Ok(Replay {
        actions,
        interrupted: true,
        stale_blocked: true,
        #[cfg(unix)]
        agent_decisions: consultation()?,
        landed: true,
    })
}
