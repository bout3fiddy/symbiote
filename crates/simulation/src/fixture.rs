use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::{Action, Outcome, Reply, Step};
use symbiote_engine::{Controller, Event, Options, Plan, RUNNER, Repo, Snapshot, Workers, process};
use symbiote_providers::{Model, Sandbox, Team, Triage, TriagedTeam};
use tempfile::tempdir;

use crate::samples::{Sample, sample};
use symbiote_engine::{Access, Runtime, connect};

fn merge_payload(q: &Value) -> Result<Value> {
    let mut base: Value = serde_json::from_str(
        q["messages"][1]["content"]
            .as_str()
            .context("missing payload")?,
    )?;
    if let Some(stage_str) = q["messages"].get(2).and_then(|m| m["content"].as_str())
        && let Ok(Value::Object(stage)) = serde_json::from_str::<Value>(stage_str)
        && let Some(obj) = base.as_object_mut()
    {
        for (k, v) in stage {
            obj.insert(k, v);
        }
    }
    Ok(base)
}

struct Script {
    case: Sample,
    calls: usize,
    hunted: bool,
    first: String,
    prefix_system: String,
    prefix_user: String,
}

impl Model for Script {
    fn complete(&mut self, request: Value) -> Result<Value> {
        let model = request["model"].as_str().context("missing model")?;
        if self.calls == 0 {
            self.hunted = true;
            self.first = model.into();
        }
        let payload = merge_payload(&request)?;
        if let Some(choices) = payload.as_array() {
            ensure!(
                request["reasoning_effort"] == "low"
                    && choices.len() == 2
                    && choices
                        .iter()
                        .all(|c| c.get("sources").is_some() && c.get("manifest").is_some()),
                "invalid selection"
            );
            return Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":json!({"runtime":self.case.runtime}).to_string()}}]}),
            );
        }
        let expected_max = match self.calls {
            1 | 2 | 4 | 5 => 12_288,
            _ => 24_576,
        };
        let expected_effort = if model == "deepseek/deepseek-v4.1-flash-1214" {
            "medium"
        } else {
            "high"
        };
        ensure!(
            request["reasoning_effort"] == expected_effort && request["max_tokens"] == expected_max,
            "missing stage reasoning_effort or max_tokens"
        );
        let sys = request["messages"][0]["content"]
            .as_str()
            .context("missing system")?;
        let usr = request["messages"][1]["content"]
            .as_str()
            .context("missing prefix")?;
        if self.prefix_system.is_empty() {
            self.prefix_system = sys.to_owned();
            self.prefix_user = usr.to_owned();
        } else {
            ensure!(
                self.prefix_system == sys && self.prefix_user == usr,
                "prefix cache invalidated across stages"
            );
        }
        ensure!(
            payload["runtime"] == json!(self.case.runtime) && payload["path"] == self.case.path,
            "wrong discovery"
        );
        if self.hunted {
            let hunter = self.first.as_str();
            match self.calls {
                0 => ensure!(
                    hunter == "amazon/ergo" || hunter == "glm-5.3",
                    "unexpected hunter {hunter}"
                ),
                1 => ensure!(
                    model
                        == if hunter == "amazon/ergo" {
                            "glm-5.3"
                        } else {
                            "amazon/ergo"
                        },
                    "wrong first judge {model} for hunter {hunter}"
                ),
                2 => ensure!(
                    model == "moonshotai/kimi-k3.1-pro",
                    "wrong second judge {model} for hunter {hunter}"
                ),
                3 => ensure!(model == "moonshotai/kimi-k3.1-pro", "wrong fixer"),
                4 => ensure!(
                    model
                        == if hunter == "amazon/ergo" {
                            "glm-5.3"
                        } else {
                            "amazon/ergo"
                        },
                    "wrong first reviewer {model} for hunter {hunter}"
                ),
                5 => ensure!(
                    model == "deepseek/deepseek-v4.1-flash-1214",
                    "wrong second reviewer"
                ),
                _ => bail!("duplicate call"),
            }
        } else {
            match self.calls {
                1 => ensure!(model == "amazon/ergo", "wrong first judge"),
                2 => ensure!(model == "glm-5.3", "wrong second judge"),
                3 => ensure!(
                    model == "moonshotai/kimi-k3.1-pro" || model == "glm-5.3",
                    "wrong fixer"
                ),
                4 => ensure!(model == "amazon/ergo", "wrong first reviewer"),
                5 => ensure!(
                    model == "glm-5.3" || model == "moonshotai/kimi-k3.1-pro",
                    "wrong second reviewer"
                ),
                _ => bail!("duplicate call"),
            }
        }
        let answer = match self.calls {
            0 => {
                let needle = if model == "amazon/ergo" {
                    "raw JSON object"
                } else {
                    "leading constraints"
                };
                ensure!(
                    payload["model_discipline"]
                        .as_str()
                        .is_some_and(|s| s.contains(needle)),
                    "missing model discipline overlay for {model}"
                );
                json!({"finding":{"title":"clampToMaximum returns the larger input","kind":"security","severity":"high","claim":"exceeds upper bound","evidence":"range line 1","probe":self.case.probe},"covered":"checked clamp bounds"})
            }
            1 | 2 | 4 | 5 => json!({"approve":true}),
            3 if payload["companions"][0]["path"] == "limit.py" => json!({
                "before":self.case.before,"after":self.case.after,"companions":[
                    {"slot":1,"before":"max(","after":"min("}
                ]
            }),
            3 => json!({"before":self.case.before,"after":self.case.after}),
            _ => bail!("duplicate call"),
        };
        let usage = if model == self.first {
            json!({"prompt_tokens":12,"prompt_tokens_details":{"cached_tokens":4},"completion_tokens":9,"cost_usd":0.001})
        } else {
            json!({"input_tokens":12,"input_tokens_details":{"cached_tokens":4},"output_tokens":9})
        };
        self.calls += 1;
        Ok(
            json!({"usage":usage,"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
        )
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
        for name in [
            "range.ts",
            "range.test.ts",
            "other.ts",
            "other.test.ts",
            "third.ts",
            "helper.ts",
            "spec/invariant.txt",
            "check_spec.py",
            "sim_runner.py",
        ] {
            if root.join(name).is_file() {
                fs::create_dir_all(fresh.path().join(name).parent().context("path")?)?;
                fs::copy(root.join(name), fresh.path().join(name))?;
            }
        }
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let item = entry?;
                let path = item.path();
                let name = item.file_name();
                let name = name.to_string_lossy();
                if name == ".git" || name == "node_modules" || name == "target" {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                } else if name.contains("_regression_") {
                    let rel = path.strip_prefix(root)?;
                    if let Some(parent) = fresh.path().join(rel).parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(&path, fresh.path().join(rel))?;
                }
            }
        }
        if root.join("limit.py").is_file() {
            fs::copy(root.join("limit.py"), fresh.path().join("limit.py"))?;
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
    fn execute(
        &mut self,
        _: &Step,
        _: &Plan,
        _: &Snapshot,
        _: &mut symbiote_engine::Meter,
    ) -> Result<Reply> {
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
    learning: Value,
    github: Value,
    #[cfg(unix)]
    agent_decisions: usize,
    landed: bool,
}

fn script(case: Sample) -> Result<Team<Script, Disposable>> {
    Ok(Team {
        model: Script {
            case,
            calls: 0,
            hunted: false,
            first: String::new(),
            prefix_system: String::new(),
            prefix_user: String::new(),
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
        if replies > 0 {
            repo.git(&[
                "-c",
                "commit.gpgSign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "next revision",
            ])?;
        }
        let adapter = template.replace("\"hold\"", &format!("\"{decision}\""));
        fs::write(&agent, adapter)?;
        fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
        let mut events = vec![];
        let mut controller = Controller {
            repo: &repo,
            options: Options {
                github: None,
                runtime: None,
                agent: Some(&agent),
                day: 7,
                rounds_per_day: 4,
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
            !events.contains(&Action::Baseline),
            "unexpected upfront baseline"
        );
        let commit = record.ticket.proposal.context("missing proposal")?.commit;
        ensure!(
            (repo.base()?.head == commit) == (expected == Outcome::Landed),
            "unexpected merge"
        );
        if replies == 0 {
            ensure!(
                repo.review(record.ticket.id)?["proposals_only"] == true,
                "external hold ignored"
            );
            let mut other = script(case)?;
            let mut duplicate = Controller {
                repo: &repo,
                options: Options {
                    github: None,
                    runtime: None,
                    day: 7,
                    rounds_per_day: 4,
                    auto_land: true,
                    agent: None,
                    stop: || false,
                },
                emit: &mut |_| {},
            };
            let replay = duplicate.round(&mut other)?.context("missing duplicate")?;
            ensure!(
                replay.outcome == Outcome::Duplicate
                    && other.model.calls == 1
                    && repo.base()?.head != commit,
                "duplicate proposal bypassed hold"
            );
            ensure!(
                repo.inbox(8)?["items"]
                    .as_array()
                    .is_some_and(|v| v.len() == 1),
                "lost held proposal"
            );
        }
        replies += 1;
    }
    Ok(replies)
}

pub fn replay(runtime: Runtime) -> Result<Replay> {
    recovery()?;
    queue_replay().context("concurrent fixture")?;
    if runtime == Runtime::Bun {
        failing_suite().context("existing assertion fixture")?;
        revision_replay().context("rewrite fixture")?;
        diagnostic_replay().context("diagnostic fixture")?;
        flake_and_lru_replay().context("flake and lru fixture")?;
        search_dynamic_proven_replay().context("search dynamic proven fixture")?;
        rebase_replay().context("rebase fixture")?;
        hardening_replay().context("hardening fixture")?;
        simulator_seeds_replay().context("simulator seeds fixture")?;
        ucb_memory_guards_replay().context("ucb memory guards fixture")?;
        secret_redaction_replay().context("secret redaction fixture")?;
        triage_replay().context("triage fixture")?;
        bandit_and_rollover_replay().context("bandit and rollover fixture")?;
        mend_turns_and_patch_error_replay().context("mend turns and patch error fixture")?;
        episodic_handoff_and_diff_replay().context("episodic handoff and diff fixture")?;
        pipelining_and_recovery_replay().context("pipelining and recovery fixture")?;
        sota_sibling_and_mutant_replay().context("sota sibling and mutant fixture")?;
        efficiency_pool_and_panel_replay().context("efficiency pool and panel fixture")?;
        north_star_durability_replay().context("north star durability fixture")?;
    }
    if runtime != Runtime::Custom {
        retain_regression_replay(runtime).context("retain regression fixture")?;
    }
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
            github: None,
            runtime: None,
            day: 1,
            rounds_per_day: 2,
            auto_land: true,
            agent: None,
            stop: || false,
        },
        emit: &mut emit,
    };
    let cut = ctl.round(&mut Cut)?.context("missing interrupted record")?;
    ensure!(
        cut.outcome == Outcome::Interrupted && repo.state()?.active.is_none(),
        "worker failure stranded intent"
    );
    ensure!(repo.acknowledge(1).is_err(), "repeated acknowledgement");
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
        repo.base()? == base && workers.model.calls == 6,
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
    let github = crate::delivery::replay(&repo, 2)?;
    let queued = tempdir()?;
    let checkout = init(queued.path(), case)?;
    let mut automatic = Controller {
        repo: &checkout,
        options: Options {
            github: Some(crate::delivery::preflight(&checkout)?),
            runtime: None,
            day: 1,
            rounds_per_day: 1,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    automatic.round(&mut script(case)?)?;
    let recovered = Repo::open(queued.path())?;
    ensure!(
        recovered.state()?.delivery.is_some_and(|d| d.id == 1) && recovered.land_run(1).is_err(),
        "lost automatic handoff"
    );
    recovered.withdraw(1)?;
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
    ensure!(
        repo.inspect(1, false)?["stages"][0]["result"] == "error"
            && repo.report(2)?["worker_errors"] == 1,
        "lost interruption detail"
    );
    Ok(Replay {
        github,
        runtime,
        actions,
        interrupted: true,
        stale_blocked: true,
        remote_refresh: remote_scenario()?,
        learning: learning_scenario()?,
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
        invalid
            .choose(&inventory.choices, &mut Default::default())
            .is_err(),
        "unexpected runtime accepted"
    );
    let mut events = vec![];
    let mut ctl = Controller {
        repo,
        options: Options {
            github: None,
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

fn learning_scenario() -> Result<Value> {
    use symbiote_core::{CompanionEdit, Edit, Feedback};
    let dir = tempdir()?;
    let root = dir.path();
    let mut case = sample(Runtime::Python);
    case.probe = "from clamp import clamp\nfrom limit import clamp as limit\nactual = (clamp(12, 9), limit(10, 7))\nassert actual == (9, 7), f'{actual} != (9, 7)'";
    let repo = init(root, case)?;
    fs::write(root.join("limit.py"), case.source)?;
    fs::write(root.join(case.path), format!("{}\n", case.source))?;
    repo.git(&["add", case.path, "limit.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "pair"])?;
    let base = repo.base()?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"max_files":3,"commands":["forbidden"]}"#)?;
    ensure!(
        repo.policy(Some(&policy)).is_err(),
        "unexpected policy field"
    );
    fs::write(
        &policy,
        r#"{"max_files":2,"rules":[{"path":"clamp.py","expectation":"Respect both limits"}]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let seeds = dir.path().join(".git/fixes");
    fs::write(&seeds, &base.head)?;
    repo.learn(&seeds)?;
    ensure!(
        repo.coverage(None)?["summary"]["all_paths_fit"] == 1,
        "missing coverage"
    );
    let choose = || repo.plan(repo.discover(None)?, Runtime::Python, "", 0);
    let plan = choose()?;
    ensure!(
        plan.advice.signal.prior_fixes == 1
            && plan.advice.expectations.len() == 1
            && plan.companions.len() == 1,
        "historical pair not learned"
    );
    let snapshot = repo.snapshot(&plan)?;
    let mut edit = Edit {
        invariant: None,
        before: "max(".into(),
        after: "min(".into(),
        companions: vec![],
        additional: vec![],
        files: vec![],
    };
    for slot in [0, 2, usize::MAX, 1] {
        let change = CompanionEdit {
            slot,
            before: edit.before.clone(),
            after: edit.after.clone(),
        };
        edit.companions = if slot == 1 {
            vec![change.clone(), change]
        } else {
            vec![change]
        };
        ensure!(
            snapshot.patched(&plan, &edit).is_none(),
            "accepted invalid companion"
        );
    }
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 7,
            rounds_per_day: 4,
            auto_land: true,
            runtime: None,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    fs::write(&policy, r#"{"proposals_only":true,"max_files":2}"#)?;
    repo.policy(Some(&policy))?;
    let mut initial = script(case)?;
    ensure!(
        ctl.round(&mut initial).is_err() && repo.state()?.sequence == 0 && initial.model.calls == 0,
        "policy allowed auto land"
    );
    fs::write(&policy, r#"{"max_files":2}"#)?;
    repo.policy(Some(&policy))?;
    let first = ctl.round(&mut initial)?.context("missing initial repair")?;
    ensure!(
        first.outcome == Outcome::Landed && repo.clean()?,
        "repair failed"
    );
    for path in [case.path, "limit.py"] {
        ensure!(
            fs::read_to_string(root.join(path))?.contains("min("),
            "incomplete landing"
        );
    }
    let detail = repo.inspect(1, true)?;
    ensure!(
        detail["changed"].as_array().is_some_and(|v| v.len() == 2)
            && detail["evidence"]["candidate"]["proof"]["claim"]["probe"] == case.probe,
        "missing evidence"
    );
    repo.feedback(1, Feedback::Regressed)?;
    fs::write(root.join(case.path), case.source)?;
    fs::write(root.join("limit.py"), case.source)?;
    repo.git(&["add", case.path, "limit.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "reintroduce"])?;
    let repeated = choose()?;
    ensure!(
        repeated.guards.len() == 1 && repeated.advice.signal.regressions == 1,
        "lost feedback"
    );
    let mut retry = script(case)?;
    retry.model.calls = 1;
    retry.model.first = initial.model.first;
    let second = ctl.round(&mut retry)?.context("missing recurrence")?;
    ensure!(second.outcome == Outcome::Landed, "missed recurrence");
    let trace = repo.inspect(2, false)?;
    ensure!(
        trace["stages"][0]["result"] == "recurrence"
            && trace["stages"][1]["action"] == "prove"
            && trace["stages"][1]["meter"]["replays"]
                .as_array()
                .is_some_and(|v| v.len() == 3),
        "repeated fault not proved again"
    );
    let report = repo.report(50)?;
    let models = report["models"]
        .as_object()
        .context("missing model totals")?;
    for (name, totals) in models {
        let (nano, reported) = match name.as_str() {
            "amazon/ergo" => (26877.0, true),
            "moonshotai/kimi-k3.1-pro" => (42136.0, false),
            "glm-5.3" => (14560.0, false),
            "deepseek/deepseek-v4.1-flash-1214" => (3402.0, false),
            _ => bail!("unexpected model {name}"),
        };
        let calls = totals["metered_calls"].as_u64().context("missing calls")?;
        let estimate = totals["estimated_usd"]
            .as_f64()
            .context("missing estimate")?;
        ensure!(
            calls > 0
                && totals["cached_tokens"] == calls * 4
                && totals["estimated_calls"] == calls
                && totals["known_usd"].is_number() == reported
                && (estimate * 1e9 - nano * calls as f64).abs() < 1e-6,
            "incorrect cost or cached input for {name}"
        );
    }
    ensure!(
        report["same_probe_after_land"]
            .as_array()
            .is_some_and(|v| v.len() == 1)
            && report["outcomes"]["landed"] == 2
            && report["reproduced"] == 2
            && report["models"].as_object().is_some_and(|m| m
                .values()
                .map(|u| u["metered_calls"].as_u64().unwrap_or_default())
                .sum::<u64>()
                == 11),
        "wrong history totals"
    );
    fs::write(&policy, r#"{"learning":false,"exclude":["clamp.py"]}"#)?;
    repo.policy(Some(&policy))?;
    let excluded = choose()?;
    ensure!(
        excluded.target == "limit.py"
            && excluded.companions.is_empty()
            && excluded.advice.signal.prior_fixes == 0,
        "exclusion or learning override failed"
    );
    Ok(
        json!({"files_per_patch":2,"invalid_slots_blocked":4,"historical_pairs":1,"repeated_probe":true,"reported_model_calls":11}),
    )
}

fn recovery() -> Result<()> {
    struct Fault(&'static str);
    impl Model for Fault {
        fn complete(&mut self, _: Value) -> Result<Value> {
            if self.0 == "transport" || self.0 == "timeout" {
                bail!("{}", self.0);
            }
            Ok(
                json!({"choices":[{"finish_reason":self.0,"message":{"content":"{"}}],"usage":{"prompt_tokens":16899,"completion_tokens":8192}}),
            )
        }
    }
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            auto_land: false,
            runtime: Some(Runtime::Python),
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    for kind in ["length", "stop", "transport", "timeout"] {
        let mut team = Team {
            model: Fault(kind),
            sandbox: script(case)?.sandbox,
        };
        let run = ctl.round(&mut team)?.context("missing error")?;
        ensure!(
            run.outcome == Outcome::Interrupted && repo.state()?.active.is_none(),
            "stuck after {kind}"
        );
        let data = repo.inspect(run.ticket.id, false)?;
        let stage = data["stages"]
            .as_array()
            .and_then(|a| a.last())
            .context("no stage")?;
        ensure!(
            stage["result"] == "error" && stage["action"] == "hunt",
            "wrong failure"
        );
        if kind == "length" {
            ensure!(
                stage["meter"]["calls"][0]["finish_reason"] == "length"
                    && stage["meter"]["calls"][0]["output_tokens"] == 8192,
                "billing lost"
            );
        }
    }
    struct RecoverNext {
        case: Sample,
        calls: usize,
        hunter: String,
    }
    impl Model for RecoverNext {
        fn complete(&mut self, request: Value) -> Result<Value> {
            let model = request["model"].as_str().unwrap_or("");
            let answer = match self.calls {
                0 => {
                    self.hunter = model.to_owned();
                    ensure!(
                        model == "glm-5.3",
                        "bandit should rotate past self-failed ergo to glm-5.3 (ignoring external transport/timeout), got {model}"
                    );
                    json!({"finding":{"title":"clampToMaximum returns the larger input","probe":self.case.probe}})
                }
                1 | 2 | 4 | 5 => json!({"approve": true}),
                3 => json!({"before": self.case.before, "after": self.case.after}),
                _ => bail!("unexpected call"),
            };
            self.calls += 1;
            Ok(json!({
                "usage": {"input_tokens": 100, "output_tokens": 20},
                "choices": [{"finish_reason": "stop", "message": {"content": answer.to_string()}}]
            }))
        }
    }
    let mut recover_team = Team {
        model: RecoverNext {
            case,
            calls: 0,
            hunter: String::new(),
        },
        sandbox: script(case)?.sandbox,
    };
    let prev: Vec<Value> = (1..=4)
        .filter_map(|id| repo.inspect(id, false).ok())
        .collect();
    let next = ctl.round(&mut recover_team)?.context("no next job")?;
    ensure!(
        next.outcome == Outcome::Ready,
        "next job stalled: outcome={:?} hunter={} prev={:?}",
        next.outcome,
        recover_team.model.hunter,
        prev.iter()
            .map(|v| (
                v["run"]["id"].as_u64(),
                v["lens"].as_str(),
                v["stages"]
                    .as_array()
                    .and_then(|a| a.last())
                    .map(|s| (s["meter"]["model"].as_str(), s["meter"]["reason"].as_str()))
            ))
            .collect::<Vec<_>>()
    );
    Ok(())
}

fn queue_replay() -> Result<()> {
    use std::sync::mpsc;
    use std::time::Duration;
    struct Wait(mpsc::Sender<String>, mpsc::Receiver<()>);
    impl Workers for Wait {
        fn execute(
            &mut self,
            step: &Step,
            plan: &Plan,
            _: &Snapshot,
            _: &mut symbiote_engine::Meter,
        ) -> Result<Reply> {
            match step {
                Step::Baseline => Ok(Reply::Baseline(true)),
                Step::Hunt => {
                    self.0.send(plan.target.clone())?;
                    self.1.recv_timeout(Duration::from_secs(10))?;
                    Ok(Reply::Hunt(None))
                }
                _ => bail!("unexpected step"),
            }
        }
    }
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join("second.py"), case.source)?;
    repo.git(&["add", "second.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"])?;
    let base = crate::delivery::preflight(&repo)?;
    let lease = repo.lease()?;
    ensure!(repo.running()? && repo.lease().is_err(), "two owners");
    let (tx, rx) = mpsc::channel();
    let mut releases = vec![];
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = vec![];
        for _ in 0..2 {
            let (release, gate) = mpsc::channel();
            let mut worker = Wait(tx.clone(), gate);
            releases.push(release);
            let github = Some(base.clone());
            let project = &repo;
            jobs.push(scope.spawn(move || {
                Controller {
                    repo: project,
                    options: Options {
                        github,
                        day: 1,
                        rounds_per_day: 10,
                        runtime: None,
                        auto_land: false,
                        agent: None,
                        stop: || false,
                    },
                    emit: &mut |_| {},
                }
                .round(&mut worker)
            }));
        }
        let first = rx.recv_timeout(Duration::from_secs(10))?;
        let second = rx.recv_timeout(Duration::from_secs(10))?;
        ensure!(
            first != second && repo.state()?.jobs.len() == 2,
            "duplicate or stalled assignment"
        );
        for go in releases {
            go.send(())?;
        }
        for job in jobs {
            ensure!(
                job.join()
                    .map_err(|_| anyhow::anyhow!("join"))??
                    .is_some_and(|r| r.outcome == Outcome::NoFinding),
                "failed completion"
            );
        }
        Ok(())
    })?;
    drop(lease);
    ensure!(
        !repo.running()? && repo.state()?.jobs.is_empty() && repo.state()?.recent.len() == 2,
        "leaked jobs"
    );
    Ok(())
}

fn failing_suite() -> Result<()> {
    struct MultiRed {
        step: usize,
        third_probe: String,
    }
    impl Model for MultiRed {
        fn complete(&mut self, request: Value) -> Result<Value> {
            let payload: Value = serde_json::from_str(
                request["messages"][1]["content"]
                    .as_str()
                    .context("missing payload")?,
            )?;
            let target = payload["path"].as_str().unwrap_or("");
            let answer = match self.step {
                0 => {
                    ensure!(target == "third.ts", "expected third.ts hunt, got {target}");
                    json!({"finding":{"title":"third clamp","probe":self.third_probe}})
                }
                1 | 2 | 4 | 5 | 6 | 7 | 9 | 10 | 11 | 12 | 14 | 15 => {
                    json!({"approve":true,"reason":"supported"})
                }
                3 => json!({"before":"Math.max","after":"Math.min"}),
                8 | 13 => {
                    ensure!(
                        target == "range.ts" || target == "other.ts",
                        "unexpected red repair target {target}"
                    );
                    json!({"before":"Math.max","after":"Math.min"})
                }
                _ => bail!("unexpected multi-red step {}", self.step),
            };
            self.step += 1;
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let range_test = r#"import { test } from "bun:test"
import { strict as assert } from "node:assert"
import { clampToMaximum } from "./range"
test("upper bound", () => assert.equal(clampToMaximum(12, 9), 9))
test("smaller values", () => assert.equal(clampToMaximum(9, 9), 9))
"#;
    let other_src = "export const otherClamp = (n: number, limit: number) => Math.max(n, limit)\n";
    let other_test = r#"import { test } from "bun:test"
import { strict as assert } from "node:assert"
import { otherClamp } from "./other"
test("other bound", () => assert.equal(otherClamp(12, 9), 9))
"#;
    let third_src = "export const thirdClamp = (n: number, limit: number) => Math.max(n, limit)\n";
    let third_probe = r#"import { test, expect } from "bun:test"
import { thirdClamp } from "./third"
test("third", () => expect(thirdClamp(12, 9)).toBe(9))"#;
    fs::write(dir.path().join("range.test.ts"), range_test)?;
    fs::write(dir.path().join("other.ts"), other_src)?;
    fs::write(dir.path().join("other.test.ts"), other_test)?;
    repo.git(&["add", "range.test.ts", "other.ts", "other.test.ts"])?;
    repo.git(&[
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-qm",
        "two existing assertions",
    ])?;
    fs::write(dir.path().join("third.ts"), third_src)?;
    repo.git(&["add", "third.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "third"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"retain_regression":true,"include":["third.ts","range.ts","other.ts"],"references":["range.test.ts","other.test.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let mut team = Team {
        model: MultiRed {
            step: 0,
            third_probe: third_probe.into(),
        },
        sandbox: script(case)?.sandbox,
    };
    let run_one =
        |team: &mut Team<MultiRed, Disposable>| -> Result<(symbiote_engine::Record, Vec<Action>)> {
            let mut actions = Vec::new();
            let record = Controller {
                repo: &repo,
                options: Options {
                    github: None,
                    day: 1,
                    rounds_per_day: 10,
                    runtime: None,
                    auto_land: false,
                    agent: None,
                    stop: || false,
                },
                emit: &mut |event| {
                    if let Event::Dispatch { action, .. } = event {
                        actions.push(action)
                    }
                },
            }
            .round(team)?
            .context("missing round")?;
            Ok((record, actions))
        };
    let (first, actions) = run_one(&mut team)?;
    ensure!(
        first.outcome == Outcome::Ready
            && first.ticket.target == "third.ts"
            && !actions.contains(&Action::Baseline),
        "differential pass failed: {:?} {:?}",
        first.outcome,
        actions
    );
    let cached = repo.state()?.baseline_cache;
    ensure!(
        cached.len() == 1 && cached[0].failures.len() == 2,
        "missing 2 cached baseline failures: {cached:?}"
    );
    let (second, actions) = run_one(&mut team)?;
    ensure!(
        second.outcome == Outcome::Ready
            && (second.ticket.target == "range.ts" || second.ticket.target == "other.ts")
            && !actions.contains(&Action::Hunt),
        "red test #1 failed: {:?} {:?}",
        second.outcome,
        actions
    );
    let cand2 = second.ticket.proposal.context("missing cand2")?.commit;
    ensure!(
        repo.git(&["diff", "--name-only", "HEAD", &cand2])? == second.ticket.target,
        "changed existing test #1"
    );
    let (third, actions) = run_one(&mut team)?;
    ensure!(
        third.outcome == Outcome::Ready
            && (third.ticket.target == "range.ts" || third.ticket.target == "other.ts")
            && third.ticket.target != second.ticket.target
            && !actions.contains(&Action::Hunt),
        "red test #2 failed: {:?} {:?}",
        third.outcome,
        actions
    );
    let cand3 = third.ticket.proposal.context("missing cand3")?.commit;
    ensure!(
        repo.git(&["diff", "--name-only", "HEAD", &cand3])? == third.ticket.target,
        "changed existing test #2"
    );
    Ok(())
}

fn revision_replay() -> Result<()> {
    struct Repair(usize, Sample);
    impl Model for Repair {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let c = self.1;
            let turn = self.0;
            self.0 += 1;
            let answer = match turn {
                0 => json!({"read":999}),
                1 => json!({"read":0}),
                2 => json!({"read":0}),
                3 => {
                    let messages = q["messages"].as_array().context("missing turns")?;
                    ensure!(
                        messages[4]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("invalid context slot"))
                            && messages[6]["content"]
                                .as_str()
                                .is_some_and(|s| s.contains("excerpt"))
                            && messages[8]["content"]
                                .as_str()
                                .is_some_and(|s| s.contains("repeated page")),
                        "missing read correction"
                    );
                    json!({"finding":{"title":"upper bound","probe":c.probe.replace("clampToMaximum(", "clampMissing(")}})
                }
                4 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                5 => {
                    ensure!(
                        q["model"] == "glm-5.3"
                            && q["messages"][2]["content"]
                                .as_str()
                                .is_some_and(|m| !m.contains("\"dispute\"")),
                        "unexpected first judge"
                    );
                    json!({"approve":true,"reason":"supported","summary":"line 1 uses Math.max instead of Math.min"})
                }
                6 => {
                    ensure!(
                        q["model"] == "moonshotai/kimi-k3.1-pro"
                            && q["messages"][2]["content"]
                                .as_str()
                                .is_some_and(|m| !m.contains("\"dispute\"")),
                        "unexpected second judge"
                    );
                    json!({"approve":false,"reason":"ambiguous","summary":"verify upper bound contract"})
                }
                7 => {
                    let payload = merge_payload(&q)?;
                    let dispute = payload["dispute"].to_string();
                    ensure!(
                        q["model"] == "deepseek/deepseek-v4.1-flash-1214"
                            && dispute.contains("line 1 uses Math.max instead of Math.min")
                            && dispute.contains("verify upper bound contract")
                            && !dispute.contains("amazon/ergo")
                            && !dispute.contains("glm-5.3")
                            && !dispute.contains("kimi"),
                        "missing anonymized dispute brief: {dispute}"
                    );
                    json!({"approve":true,"reason":"supported"})
                }
                8 => {
                    ensure!(
                        q["model"] == "moonshotai/kimi-k3.1-pro",
                        "first guards repair must use kimi"
                    );
                    json!({"before":c.before,"after":"Math.max.bind(null, 30)"})
                }
                9 => {
                    ensure!(
                        q["model"] == "moonshotai/kimi-k3.1-pro"
                            && q["messages"][2]["content"]
                                .as_str()
                                .is_some_and(|m| m.contains("\"quick_check\":true")),
                        "missing inner quick_check mend turn"
                    );
                    json!({"before":c.before,"after":"Math.max.bind(null, 30)"})
                }
                10 => {
                    ensure!(
                        q["model"] == "glm-5.3"
                            && q["messages"][2]["content"]
                                .as_str()
                                .is_some_and(|m| m.contains("replace_patch")),
                        "missing independent rewrite"
                    );
                    json!({"before":c.before,"after":c.after})
                }
                11 => {
                    ensure!(
                        q["model"] == "moonshotai/kimi-k3.1-pro",
                        "wrong first reviewer"
                    );
                    json!({"approve":true,"reason":"supported"})
                }
                12 => {
                    ensure!(
                        q["model"] == "deepseek/deepseek-v4.1-flash-1214",
                        "wrong second reviewer"
                    );
                    json!({"approve":true,"reason":"supported"})
                }
                _ => bail!("unexpected extra turn"),
            };
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true,"max_files":8}"#)?;
    repo.policy(Some(&policy))?;
    let mut team = Team {
        model: Repair(0, case),
        sandbox: script(case)?.sandbox,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: None,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    let r = ctl.round(&mut team)?.context("no repair")?;
    ensure!(
        r.outcome == Outcome::Ready && team.model.0 == 13,
        "revision failed {:?}",
        repo.inspect(1, false)?["stages"]
    );
    let review = repo.review(1)?;
    ensure!(
        review["files"].as_array().is_some_and(|a| a.len() == 2),
        "missing durable test"
    );
    Ok(())
}

fn diagnostic_replay() -> Result<()> {
    struct CheckRetry {
        turn: usize,
        case: Sample,
        reject_review: bool,
    }
    impl Model for CheckRetry {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let c = self.case;
            let turn = self.turn;
            self.turn += 1;
            let payload = merge_payload(&q)?;
            let answer = if !self.reject_review {
                match turn {
                    0 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                    1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                    3 => {
                        json!({"before":"Math.max(n, limit)","after":"(n > limit ? limit : n === 5 ? 99 : n)"})
                    }
                    4 => {
                        let corr = &payload["correction"];
                        let diag = corr["check_diagnostic"]
                            .as_str()
                            .context("missing check_diagnostic")?;
                        let failed = corr["failed_tests"]
                            .as_array()
                            .context("missing failed_tests")?;
                        ensure!(
                            q["model"] == "glm-5.3"
                                && corr["prior"]["replace_patch"]["after"]
                                    .as_str()
                                    .is_some_and(|s| s.contains("99"))
                                && corr["probe_output"].is_null()
                                && !diag.is_empty()
                                && diag.len() <= 16 * 1024
                                && diag.contains("Expected: 5")
                                && diag.contains("Received: 99")
                                && failed
                                    .contains(&json!(["other.test.ts", "preserves equal five"])),
                            "missing verify check diagnostic: {corr}"
                        );
                        json!({"before":c.before,"after":c.after})
                    }
                    _ => bail!("unexpected check diagnostic turn {turn}"),
                }
            } else {
                match turn {
                    0 => json!({"finding":{"title":"upper bound","probe":c.probe}}),
                    1 | 2 | 7 | 8 => json!({"approve":true,"reason":"supported"}),
                    3 => json!({"before":c.before,"after":c.after}),
                    4 => {
                        json!({"approve":false,"reason":"overfit","summary":"special-cased inputs"})
                    }
                    5 => {
                        json!({"approve":false,"reason":"overfit","summary":"missing general fix"})
                    }
                    6 => {
                        let corr = &payload["correction"];
                        ensure!(
                            q["model"] == "glm-5.3"
                                && corr["prior"]["replace_patch"]["after"] == c.after
                                && corr["review_rejection"] == "overfit"
                                && corr["reason"] == "overfit"
                                && corr["review_summary"]
                                    .to_string()
                                    .contains("special-cased inputs"),
                            "missing review rejection correction: {corr}"
                        );
                        json!({"before":c.before,"after":c.after})
                    }
                    _ => bail!("unexpected review rejection turn {turn}"),
                }
            };
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    for reject_review in [false, true] {
        let case = Sample {
            metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
            ..sample(Runtime::Bun)
        };
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let test = r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("preserves equal five", () => {
    for (let i = 0; i < 400; i++) console.log("noise ".repeat(20))
    expect(clampToMaximum(5, 5)).toBe(5)
})
"#;
        fs::write(dir.path().join("other.test.ts"), test)?;
        repo.git(&["add", "other.test.ts"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "suite"])?;
        let mut team = Team {
            model: CheckRetry {
                turn: 0,
                case,
                reject_review,
            },
            sandbox: script(case)?.sandbox,
        };
        let mut ctl = Controller {
            repo: &repo,
            options: Options {
                github: None,
                day: 1,
                rounds_per_day: 10,
                runtime: None,
                auto_land: false,
                agent: None,
                stop: || false,
            },
            emit: &mut |_| {},
        };
        let r = ctl.round(&mut team)?.context("missing diagnostic run")?;
        let expected_turns = if reject_review { 9 } else { 7 };
        ensure!(
            r.outcome == Outcome::Ready && team.model.turn == expected_turns,
            "diagnostic replay failed: {:?} turns={}",
            r.outcome,
            team.model.turn
        );
    }
    Ok(())
}

fn flake_and_lru_replay() -> Result<()> {
    let mut state = symbiote_engine::State::default();
    for i in 0..25 {
        state.record_baseline(format!("{i:040x}:Bun"), vec![], false);
    }
    ensure!(
        state.baseline_cache.len() == 20
            && state.baseline_entry(&format!("{:040x}:Bun", 0)).is_none()
            && state.baseline_entry(&format!("{:040x}:Bun", 5)).is_some()
            && state.baseline_entry(&format!("{:040x}:Bun", 24)).is_some(),
        "baseline LRU eviction broken"
    );
    struct FlakySandbox {
        inner: Disposable,
        suite_calls: usize,
    }
    impl Sandbox for FlakySandbox {
        fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
            let runner = fs::read_to_string(root.join(RUNNER))?;
            let is_suite = runner.contains(r#"\"suite\":true"#);
            if is_suite {
                self.suite_calls += 1;
                if self.suite_calls == 1 {
                    let result = json!({
                        "checks": false,
                        "suite_only_fail": true,
                        "probes": [
                            {"code": 0, "output": "bun test v1.3.5\n(pass) limit\n 1 pass\n 0 fail\n 3 expect() calls\n"},
                            {"code": 0, "output": "bun test v1.3.5\n(pass) limit\n 1 pass\n 0 fail\n 3 expect() calls\n"},
                            {"code": 0, "output": "bun test v1.3.5\n(pass) limit\n 1 pass\n 0 fail\n 3 expect() calls\n"}
                        ],
                        "timings": [{"phase": "check", "index": 0, "code": 1, "duration_ms": 10}],
                        "guards": [],
                        "failure": null,
                        "check_diagnostic": "(fail) transient flake",
                        "failed_tests": [["range.test.ts", "transient flake"]],
                    });
                    return Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes());
                }
            }
            self.inner.run(root)
        }
    }
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let test = r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("transient flake", () => expect(clampToMaximum(5, 5)).toBe(5))
"#;
    fs::write(dir.path().join("range.test.ts"), test)?;
    repo.git(&["add", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "flake"])?;
    let mut team = Team {
        model: Script {
            case,
            calls: 0,
            hunted: false,
            first: String::new(),
            prefix_system: String::new(),
            prefix_user: String::new(),
        },
        sandbox: FlakySandbox {
            inner: Disposable {
                case,
                cache: tempdir()?,
            },
            suite_calls: 0,
        },
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: None,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing flake run")?;
    ensure!(
        run.outcome == Outcome::Ready && team.sandbox.suite_calls == 3,
        "flake recheck did not rescue transient failure: {:?} calls={}",
        run.outcome,
        team.sandbox.suite_calls
    );
    let trace = repo.inspect(1, false)?;
    let verify_stage = trace["stages"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["action"] == "verify"))
        .context("missing verify stage")?;
    ensure!(
        verify_stage["meter"]["differential_pass"] == true,
        "missing differential_pass flag"
    );
    let review = repo.review(1)?;
    ensure!(
        review["independent_review"] == true,
        "differential bundle rejected"
    );
    Ok(())
}

fn search_dynamic_proven_replay() -> Result<()> {
    ensure!(
        !symbiote_engine::probe_isolates_suite(Runtime::Bun, "mock.module('react', () => ({}))")
            && symbiote_engine::probe_isolates_suite(Runtime::Bun, "expect(1).toBe(1)"),
        "probe isolation check broken"
    );
    struct DynamicModel {
        turn: usize,
        probe: String,
        fail_first_round: bool,
    }
    impl Model for DynamicModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let messages = q["messages"].as_array().context("missing messages")?;
            let payload = merge_payload(&q)?;
            let catalog = payload["catalog"].as_array().context("missing catalog")?;
            let helper_slot = catalog
                .iter()
                .find(|entry| entry[1] == "helper.ts")
                .and_then(|entry| entry[0].as_u64())
                .context("missing helper.ts in catalog")?;
            let turn = self.turn;
            self.turn += 1;
            let answer = if self.fail_first_round {
                match turn {
                    0 => json!({"search":"Math.max"}),
                    1 => {
                        let hits = messages[4]["content"]
                            .as_str()
                            .context("missing search response")?;
                        ensure!(
                            hits.contains("helper.ts") && hits.contains("Math.max"),
                            "search missed helper.ts: {hits}"
                        );
                        json!({"search":"Math.max"})
                    }
                    2 => {
                        let err = messages[6]["content"]
                            .as_str()
                            .context("missing repeated search error")?;
                        ensure!(
                            err.contains("repeated search"),
                            "expected repeated search error: {err}"
                        );
                        json!({"finding":{"title":"helper uses max","probe":self.probe}})
                    }
                    3 | 4 => json!({"approve":true,"reason":"supported"}),
                    5 | 6 => json!({"files":[{"catalog_slot":999,"before":"x","after":"y"}]}),
                    _ => bail!("unexpected fail-round turn {turn}"),
                }
            } else {
                match turn {
                    0 | 1 => {
                        ensure!(
                            !payload["guidance"]["open_findings"]
                                .to_string()
                                .contains("helper uses max"),
                            "resumed proven bug poisoned open_findings with itself: {}",
                            payload["guidance"]["open_findings"]
                        );
                        json!({"approve":true,"reason":"supported"})
                    }
                    4 | 5 => json!({"approve":true,"reason":"supported"}),
                    2 => {
                        ensure!(
                            q["model"] == "moonshotai/kimi-k3.1-pro",
                            "expected kimi on guards"
                        );
                        json!({"files":[{"catalog_slot":helper_slot,"before":"Math.max","after":"Math.max.bind(null, 50)"}]})
                    }
                    3 => {
                        ensure!(
                            q["model"] == "moonshotai/kimi-k3.1-pro"
                                && payload["correction"]["quick_check"] == true,
                            "expected same-writer fast quick_check mend"
                        );
                        json!({"files":[{"catalog_slot":helper_slot,"before":"Math.max","after":"Math.min"}]})
                    }
                    _ => bail!("unexpected resume-round turn {turn}"),
                }
            };
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        source: "import { helperClamp } from './helper'\nexport const clampToMaximum = (n: number, limit: number) => helperClamp(n, limit)\n",
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("helper.ts"),
        "export const helperClamp = (n: number, limit: number) => Math.max(n, limit)\n",
    )?;
    repo.git(&["add", "helper.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "helper"])?;
    fs::write(
        dir.path().join("range.ts"),
        "import { helperClamp } from './helper'\nexport const clampToMaximum = (n: number, limit: number) => {\n    return helperClamp(n, limit)\n}\n",
    )?;
    repo.git(&["add", "range.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "target"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"max_files":6,"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    let mut team1 = Team {
        model: DynamicModel {
            turn: 0,
            probe: case.probe.into(),
            fail_first_round: true,
        },
        sandbox: script(case)?.sandbox,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: None,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    let failed = ctl.round(&mut team1)?.context("missing proven-fail run")?;
    ensure!(
        failed.outcome == Outcome::NoRepair && repo.state()?.proven.len() == 1,
        "proven bug not retained: {:?} {:?}",
        failed.outcome,
        repo.state()?.proven
    );
    let mut actions = Vec::new();
    let mut team2 = Team {
        model: DynamicModel {
            turn: 0,
            probe: case.probe.into(),
            fail_first_round: false,
        },
        sandbox: script(case)?.sandbox,
    };
    let resumed = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: None,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team2)?
    .context("missing resumed run")?;
    ensure!(
        resumed.outcome == Outcome::Ready
            && !actions.contains(&Action::Hunt)
            && repo.state()?.proven.is_empty(),
        "proven resume failed: {:?} {:?} {:?}",
        resumed.outcome,
        actions,
        repo.state()?.proven
    );
    let review = repo.review(resumed.ticket.id)?;
    let files = review["files"].as_array().context("missing review files")?;
    ensure!(
        files.iter().any(|f| f == "helper.ts") && !files.iter().any(|f| f == "range.ts"),
        "expected dynamic helper-only edit without slot 0 mutation: {files:?}"
    );
    Ok(())
}

fn rebase_replay() -> Result<()> {
    struct ReviewCounter {
        reviews: usize,
    }
    impl Model for ReviewCounter {
        fn complete(&mut self, _q: Value) -> Result<Value> {
            self.reviews += 1;
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported"}).to_string()}}]}),
            )
        }
    }
    struct MemHost {
        main: String,
        branch: Option<String>,
        candidate: String,
        merges: u32,
        deletes: u32,
    }
    impl symbiote_engine::acceptance::Remote for &mut MemHost {
        fn current(&mut self, _: &symbiote_engine::acceptance::Policy) -> Result<String> {
            Ok(self.main.clone())
        }
        fn stage(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            bundle: &symbiote_engine::acceptance::Bundle,
        ) -> Result<String> {
            ensure!(bundle.ticket.base.head == self.main);
            let sha = bundle
                .ticket
                .proposal
                .as_ref()
                .context("missing proposal")?
                .commit
                .clone();
            self.candidate = sha.clone();
            Ok(sha)
        }
        fn publish(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            _: &str,
            head: &str,
        ) -> Result<()> {
            self.branch = Some(head.to_owned());
            Ok(())
        }
        fn branch(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            _: &str,
        ) -> Result<Option<String>> {
            Ok(self.branch.clone())
        }
        fn checks(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            _: &str,
            _: &str,
        ) -> Result<symbiote_core::accept::Gate> {
            Ok(symbiote_core::accept::Gate::Passed)
        }
        fn verify(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            head: &str,
            _: &str,
            base: &str,
        ) -> Result<()> {
            ensure!(self.candidate == head && self.main == base);
            Ok(())
        }
        fn contains(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            _: &str,
            _: &str,
        ) -> Result<bool> {
            Ok(self.merges > 0)
        }
        fn merge(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            head: &str,
        ) -> Result<symbiote_core::accept::Merge> {
            self.merges += 1;
            self.main = head.to_owned();
            Ok(symbiote_core::accept::Merge::Confirmed)
        }
        fn delete_branch(
            &mut self,
            _: &symbiote_engine::acceptance::Policy,
            _: &str,
        ) -> Result<()> {
            self.branch = None;
            self.deletes += 1;
            Ok(())
        }
    }
    struct CatalogShiftModel {
        case: Sample,
        calls: usize,
    }
    impl Model for CatalogShiftModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let payload = merge_payload(&q)?;
            let call = self.calls;
            self.calls += 1;
            let answer = match call {
                0 => {
                    json!({"finding":{"title":"clampToMaximum returns the larger input","kind":"security","severity":"high","claim":"exceeds upper bound","evidence":"range line 1","probe":self.case.probe}})
                }
                1 | 2 | 4 | 5 => json!({"approve":true,"reason":"supported"}),
                3 => {
                    let catalog = payload["catalog"].as_array().context("missing catalog")?;
                    let slot = catalog
                        .iter()
                        .find(|entry| entry[1] == self.case.path)
                        .and_then(|entry| entry[0].as_u64())
                        .context("missing target in catalog")?;
                    json!({"files":[{"catalog_slot":slot,"before":self.case.before,"after":self.case.after}]})
                }
                _ => bail!("unexpected call {call}"),
            };
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    struct RebaseProbe {
        inner: Team<ReviewCounter, Disposable>,
        verify_fast: Option<bool>,
        verify_calls: usize,
    }
    impl Workers for RebaseProbe {
        fn execute(
            &mut self,
            step: &Step,
            plan: &Plan,
            snapshot: &Snapshot,
            meter: &mut symbiote_engine::Meter,
        ) -> Result<Reply> {
            if matches!(step, Step::Verify(_)) {
                self.verify_fast = Some(meter.fast_rebase);
                self.verify_calls += 1;
            }
            self.inner.execute(step, plan, snapshot, meter)
        }
    }
    const VERIFIER_SCRIPT: &str = "cat >/dev/null\necho x >> verify-count\nprintf 'verified\\n'\n";
    const VERIFIER_SHA: &str = "c8f8cf6c5b16c205a0b57b5fc26c52a4630fd7526e6b495f87eb2ceff1bf669f";
    let case = sample(Runtime::Bun);
    for mode in [
        "disjoint",
        "catalog_shift",
        "overlap",
        "already_fixed",
        "conflict",
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let pre = crate::delivery::preflight(&repo)?;
        let count_file = repo.state_dir.join("verify-count");
        let pre = if mode == "disjoint" {
            fs::write(repo.state_dir.join("verify"), VERIFIER_SCRIPT)?;
            let gpath = repo.state_dir.join("github.json");
            let mut gp: Value = serde_json::from_slice(&fs::read(&gpath)?)?;
            gp["verifier_sha256"] = json!(VERIFIER_SHA);
            fs::write(&gpath, serde_json::to_vec(&gp)?)?;
            let mut h = MemHost {
                main: repo.base()?.head,
                branch: None,
                candidate: String::new(),
                merges: 0,
                deletes: 0,
            };
            repo.github_ready(|| Ok(&mut h))?
        } else {
            pre
        };
        let mut ctl = Controller {
            repo: &repo,
            options: Options {
                github: Some(pre),
                day: 1,
                rounds_per_day: 10,
                runtime: None,
                auto_land: false,
                agent: None,
                stop: || false,
            },
            emit: &mut |_| {},
        };
        let run = if mode == "catalog_shift" {
            let mut team = Team {
                model: CatalogShiftModel { case, calls: 0 },
                sandbox: Disposable {
                    case,
                    cache: tempdir()?,
                },
            };
            ctl.round(&mut team)?.context("missing candidate")?
        } else {
            ctl.round(&mut script(case)?)?
                .context("missing candidate")?
        };
        ensure!(run.outcome == Outcome::Ready, "candidate not ready");
        match mode {
            "disjoint" | "catalog_shift" => {
                fs::write(dir.path().join("other.ts"), "export const extra = 1\n")?;
                repo.git(&["add", "other.ts"])?;
            }
            "overlap" => {
                fs::write(
                    dir.path().join("range.ts"),
                    format!("export const unrelated = 1\n{}", case.source),
                )?;
                repo.git(&["add", "range.ts"])?;
            }
            "already_fixed" => {
                fs::write(
                    dir.path().join("range.ts"),
                    case.source.replace(case.before, case.after),
                )?;
                repo.git(&["add", "range.ts"])?;
            }
            "conflict" => {
                fs::write(
                    dir.path().join("range.ts"),
                    "export const clampToMaximum = (n: number, limit: number) => (n > limit ? n : limit)\n",
                )?;
                repo.git(&["add", "range.ts"])?;
            }
            _ => bail!("unknown mode"),
        }
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", mode])?;
        let moved_head = repo.base()?.head;
        let mut host = MemHost {
            main: moved_head.clone(),
            branch: None,
            candidate: String::new(),
            merges: 0,
            deletes: 0,
        };
        let mut rebaser = RebaseProbe {
            inner: Team {
                model: ReviewCounter { reviews: 0 },
                sandbox: Disposable {
                    case,
                    cache: tempdir()?,
                },
            },
            verify_fast: None,
            verify_calls: 0,
        };
        let first = repo.accept_with(run.ticket.id, || Ok(&mut host), Some(&mut rebaser))?;
        if mode == "already_fixed" || mode == "conflict" {
            ensure!(
                first["outcome"] == "stale" && host.merges == 0,
                "{mode} should close stale: {first}"
            );
            continue;
        }
        ensure!(
            first["pending"]["base"] == moved_head && first["pending"]["phase"] == "preparing",
            "{mode} did not rebase onto moved head: {first}"
        );
        if mode == "disjoint" || mode == "catalog_shift" {
            ensure!(
                rebaser.inner.model.reviews == 0 && rebaser.verify_fast == Some(true),
                "{mode} rebase review={} fast={:?}",
                rebaser.inner.model.reviews,
                rebaser.verify_fast
            );
        } else {
            ensure!(
                rebaser.inner.model.reviews == 2 && rebaser.verify_fast == Some(false),
                "overlap rebase must re-run full verify + 2-of-3 review, got reviews={} fast={:?}",
                rebaser.inner.model.reviews,
                rebaser.verify_fast
            );
        }
        let mut settled = first;
        for _ in 0..4 {
            if settled.get("outcome").is_some() {
                break;
            }
            settled = repo.accept_with(run.ticket.id, || Ok(&mut host), Some(&mut rebaser))?;
        }
        ensure!(
            settled["outcome"] == "landed"
                && host.merges == 1
                && host.branch.is_none()
                && host.deletes >= 1,
            "{mode} rebase failed to land or clean temp branch: {settled}"
        );
        if mode == "disjoint" {
            let calls = fs::read_to_string(&count_file)?.lines().count();
            ensure!(calls == 1, "verifier ran {calls} times instead of once");
        }
    }
    {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let other_case = Sample {
            runtime: Runtime::Bun,
            path: "other.ts",
            manifest: case.manifest,
            metadata: case.metadata,
            source: "export const otherClamp = (n: number, limit: number) => (n > limit ? n : limit)\n",
            before: "n > limit ? n : limit",
            after: "n > limit ? limit : n",
            probe: "import { expect, test } from \"bun:test\"\nimport { otherClamp } from \"./other.ts\"\ntest(\"other clamp\", () => { expect(otherClamp(9, 4)).toBe(4) })\n",
        };
        fs::write(dir.path().join("other.ts"), other_case.source)?;
        repo.git(&["add", "other.ts"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "add other"])?;
        let count_file = repo.state_dir.join("verify-count");
        let _ = crate::delivery::preflight(&repo)?;
        fs::write(repo.state_dir.join("verify"), VERIFIER_SCRIPT)?;
        let gpath = repo.state_dir.join("github.json");
        let mut gp: Value = serde_json::from_slice(&fs::read(&gpath)?)?;
        gp["verifier_sha256"] = json!(VERIFIER_SHA);
        fs::write(&gpath, serde_json::to_vec(&gp)?)?;
        let mut pre_host = MemHost {
            main: repo.base()?.head,
            branch: None,
            candidate: String::new(),
            merges: 0,
            deletes: 0,
        };
        let pre = repo.github_ready(|| Ok(&mut pre_host))?;
        let mut ctl = Controller {
            repo: &repo,
            options: Options {
                github: Some(pre),
                day: 1,
                rounds_per_day: 10,
                runtime: None,
                auto_land: false,
                agent: None,
                stop: || false,
            },
            emit: &mut |_| {},
        };
        let run1 = ctl
            .round(&mut script(other_case)?)?
            .context("missing first candidate")?;
        let run2 = ctl
            .round(&mut script(case)?)?
            .context("missing second candidate")?;
        ensure!(
            run1.outcome == Outcome::Ready && run2.outcome == Outcome::Ready,
            "both candidates must be ready"
        );
        let mut host = MemHost {
            main: repo.base()?.head,
            branch: None,
            candidate: String::new(),
            merges: 0,
            deletes: 0,
        };
        let mut rebaser = RebaseProbe {
            inner: Team {
                model: ReviewCounter { reviews: 0 },
                sandbox: Disposable {
                    case,
                    cache: tempdir()?,
                },
            },
            verify_fast: None,
            verify_calls: 0,
        };
        let first_id = repo
            .state()?
            .delivery
            .context("missing active delivery")?
            .id;
        let second_id = repo.state()?.queue[0].id;
        let _ = repo.accept_with(first_id, || Ok(&mut host), Some(&mut rebaser))?;
        let _ = repo.accept_with(first_id, || Ok(&mut host), Some(&mut rebaser))?;
        let merged_sha = match repo.state()?.delivery.context("missing monitoring")?.phase {
            symbiote_core::accept::Phase::Monitoring(s) => s,
            other => bail!("expected monitoring phase, got {other:?}"),
        };
        repo.git(&["reset", "--hard", &merged_sha])?;
        let pre_res = repo
            .pre_rebase_next(&mut rebaser)?
            .context("expected pre_rebase_next work")?;
        ensure!(
            pre_res["pre_rebased"] == second_id && pre_res["base"] == merged_sha,
            "unexpected pre_rebase result: {pre_res}"
        );
        ensure!(
            rebaser.verify_calls == 1 && rebaser.verify_fast == Some(true),
            "pre_rebase must fast-verify once"
        );
        let verify_before_second = fs::read_to_string(&count_file)?.lines().count();
        let landed1 = repo.accept_with(first_id, || Ok(&mut host), Some(&mut rebaser))?;
        ensure!(landed1["outcome"] == "landed", "first must land: {landed1}");
        let published2 = repo.accept_with(second_id, || Ok(&mut host), Some(&mut rebaser))?;
        ensure!(
            published2["pending"]["phase"]["checking"].is_string(),
            "pre-rebased second fix should publish immediately: {published2}"
        );
        let verify_after_second = fs::read_to_string(&count_file)?.lines().count();
        ensure!(
            rebaser.verify_calls == 1 && verify_after_second == verify_before_second,
            "pre-rebased second fix re-ran verify or verifier"
        );
    }
    Ok(())
}

fn retain_regression_replay(runtime: Runtime) -> Result<()> {
    let case = sample(runtime);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(runtime),
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    let run = ctl
        .round(&mut script(case)?)?
        .context("missing retained run")?;
    ensure!(
        run.outcome == Outcome::Ready,
        "retain_regression failed on {runtime:?}: {:?}",
        run.outcome
    );
    let review = repo.review(run.ticket.id)?;
    let files = review["files"].as_array().context("missing files")?;
    ensure!(
        files.len() == 2
            && files
                .iter()
                .any(|f| f.as_str().is_some_and(|s| s.contains("_regression_"))),
        "missing retained regression test on {runtime:?}: {files:?}"
    );
    Ok(())
}

fn hardening_replay() -> Result<()> {
    struct HardenModel {
        turn: usize,
        probe: String,
    }
    impl Model for HardenModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let payload = merge_payload(&q)?;
            let catalog = payload["catalog"].as_array().context("missing catalog")?;
            let slot_of = |name: &str| {
                catalog
                    .iter()
                    .find(|e| e[1] == name)
                    .and_then(|e| e[0].as_u64())
            };
            let test_slot = slot_of("range.test.ts").context("missing test slot")?;
            let spec_slot = slot_of("spec/invariant.txt").context("missing spec slot")?;
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => json!({"finding":{"title":"upper bound","probe":self.probe}}),
                1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                3 => json!({
                    "before": "Math.max",
                    "after": "Math.min",
                    "files": [
                        {
                            "catalog_slot": test_slot,
                            "before": "expect(clampToMaximum(5, 5)).toBe(5)",
                            "after": "expect(clampToMaximum(5, 5)).toBe(5)\n  expect(1).toBe(1)"
                        }
                    ]
                }),
                4 => {
                    let diag = payload["correction"]["check_diagnostic"]
                        .as_str()
                        .unwrap_or("");
                    ensure!(
                        q["model"] == "glm-5.3" && diag.contains("reverted"),
                        "missing mutant-kill rejection diagnostic: {}",
                        payload["correction"]
                    );
                    json!({
                        "before": "Math.max",
                        "after": "Math.min",
                        "files": [
                            {
                                "catalog_slot": test_slot,
                                "before": "expect(clampToMaximum(5, 5)).toBe(5)",
                                "after": "expect(clampToMaximum(5, 5)).toBe(5)\n  expect(clampToMaximum(20, 10)).toBe(10)"
                            },
                            {
                                "catalog_slot": spec_slot,
                                "before": "INVARIANT: base",
                                "after": "INVARIANT: base\nINVARIANT: clamp_min"
                            }
                        ]
                    })
                }
                _ => bail!("unexpected hardening turn {turn}"),
            };
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("range.test.ts"),
        "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\ntest('equal', () => {\n  expect(clampToMaximum(5, 5)).toBe(5)\n})\n",
    )?;
    fs::create_dir_all(dir.path().join("spec"))?;
    fs::write(dir.path().join("spec/invariant.txt"), "INVARIANT: base\n")?;
    fs::write(
        dir.path().join("check_spec.py"),
        "from pathlib import Path\nspec = Path('spec/invariant.txt').read_text()\nsrc = Path('range.ts').read_text()\nif 'INVARIANT: clamp_min' in spec and 'Math.min' not in src:\n    raise SystemExit(1)\n",
    )?;
    repo.git(&[
        "add",
        "range.test.ts",
        "spec/invariant.txt",
        "check_spec.py",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "hardening"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"max_files":4,"exclude":["check_spec.py"],"hardening_paths":["spec/"],"mutation_verify":["python3","check_spec.py"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)?;
    let snapshot = repo.snapshot(&plan)?;
    let test_slot = plan
        .context
        .iter()
        .position(|p| p == "range.test.ts")
        .context("missing test slot")?;
    let weakened = symbiote_core::Edit {
        invariant: None,
        before: "Math.max".into(),
        after: "Math.min".into(),
        companions: vec![],
        additional: vec![],
        files: vec![symbiote_core::FileEdit {
            catalog_slot: test_slot,
            before: "expect(clampToMaximum(5, 5)).toBe(5)".into(),
            after: "expect(clampToMaximum(5, 5)).toBeDefined()".into(),
        }],
    };
    ensure!(
        snapshot.patched(&plan, &weakened).is_none(),
        "weakening hardening edit was accepted"
    );
    let mut team = Team {
        model: HardenModel {
            turn: 0,
            probe: case.probe.into(),
        },
        sandbox: script(case)?.sandbox,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: None,
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing hardening run")?;
    ensure!(
        run.outcome == Outcome::Ready && team.model.turn == 7,
        "hardening replay failed: {:?} turns={}",
        run.outcome,
        team.model.turn
    );
    let review = repo.review(run.ticket.id)?;
    let files = review["files"].as_array().context("missing files")?;
    ensure!(
        files.len() == 3
            && files.iter().any(|f| f == "range.ts")
            && files.iter().any(|f| f == "range.test.ts")
            && files.iter().any(|f| f == "spec/invariant.txt"),
        "hardening files missing from review bundle: {files:?}"
    );
    Ok(())
}

fn simulator_seeds_replay() -> Result<()> {
    let case = sample(Runtime::Python);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("clamp.py"),
        format!("{}\n\n\n\ndef keep():\n    return 1\n", case.source),
    )?;
    fs::write(
        dir.path().join("sim_runner.py"),
        "import os, sys\nfrom clamp import clamp\nstart, count = int(sys.argv[1]), int(sys.argv[2])\nsteps = int(os.environ.get('STEPS', '500'))\nfor seed in range(start, start + count):\n    if seed == 1005 and steps >= 17 and clamp(12, 9) != 9:\n        print(f'seed {seed} failed')\n        raise SystemExit(1)\nprint(f'all {count} seeds passed')\n",
    )?;
    repo.git(&["add", "clamp.py", "sim_runner.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "sim"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"exclude":["sim_runner.py"]}"#)?;
    repo.policy(Some(&policy))?;
    let sim_cfg = json!({
        "enabled": true,
        "next": 1000,
        "runtime": "python",
        "command": ["python3", "sim_runner.py", "{start}", "{count}"],
        "target": "clamp.py",
        "probe_template": "from clamp import clamp\nactual = clamp(12, 9)\nassert actual == 9, f'seed={seed} steps={steps} actual={actual}'"
    });
    fs::write(
        repo.state_dir.join("simulation.json"),
        serde_json::to_vec(&sim_cfg)?,
    )?;
    let mut vm = Disposable {
        case,
        cache: tempdir()?,
    };
    let ran = symbiote_providers::seeds::slice_on(&repo, &mut vm, true)?;
    ensure!(ran, "simulator slice did not run");
    let st = repo.state()?;
    ensure!(
        st.sim_claims.len() == 1 && st.sim_claims[0].seed == 1005 && st.sim_claims[0].steps == 17,
        "shrunk seed claim not queued: {:?}",
        st.sim_claims
    );
    let mut team = script(case)?;
    team.model.calls = 1;
    let mut actions = Vec::new();
    let landed = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(Runtime::Python),
            auto_land: true,
            agent: None,
            stop: || false,
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team)?
    .context("missing simulator repair")?;
    ensure!(
        landed.outcome == Outcome::Landed
            && !actions.contains(&Action::Hunt)
            && repo.state()?.sim_claims.is_empty(),
        "simulator claim did not land cleanly: {:?} {:?}",
        landed.outcome,
        actions
    );
    let head = repo.base()?.head;
    let mut ledger: Value =
        serde_json::from_slice(&fs::read(repo.state_dir.join("simulation.json"))?)?;
    ensure!(
        ledger["mutants"]
            .as_array()
            .is_some_and(|m| m.iter().any(|v| v == &head)),
        "landed commit not appended to simulation.json#mutants: {ledger}"
    );
    let clamp_after = fs::read_to_string(dir.path().join("clamp.py"))?;
    fs::write(
        dir.path().join("clamp.py"),
        format!("{clamp_after}\ndef unrelated_helper(x):\n    return x + 1\n"),
    )?;
    repo.git(&["add", "clamp.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "unrelated"])?;
    ledger["slices"] = json!(4);
    ledger["next"] = json!(1010);
    ledger["failure"] = Value::Null;
    fs::write(
        repo.state_dir.join("simulation.json"),
        serde_json::to_vec(&ledger)?,
    )?;
    let mut_ran = symbiote_providers::seeds::slice_on(&repo, &mut vm, true)?;
    ensure!(mut_ran, "contextual mutation slice did not run");
    let inbox = repo.inbox(16)?;
    let report = repo.report(16)?;
    ensure!(
        inbox["simulator"]["escapes"] == 1
            && inbox["simulator"]["escape_shas"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == &head))
            && report["attention"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "simulator_gap"))
            && report["health"].is_object(),
        "surviving contextual mutant escape not surfaced: inbox={inbox}"
    );
    fs::write(
        dir.path().join("clamp.py"),
        format!(
            "{}\ndef exported_for_sim():\n    return 1\n",
            fs::read_to_string(dir.path().join("clamp.py"))?
        ),
    )?;
    fs::write(
        dir.path().join("sim_runner.py"),
        "import sys\nfrom clamp import clamp, exported_for_sim\nassert exported_for_sim() == 1\nstart, count = int(sys.argv[1]), int(sys.argv[2])\nprint(f'all {count} seeds passed')\n",
    )?;
    repo.git(&["add", "clamp.py", "sim_runner.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "export"])?;
    let broken_sha = repo.base()?.head;
    let mut ledger2: Value =
        serde_json::from_slice(&fs::read(repo.state_dir.join("simulation.json"))?)?;
    ledger2["mutants"] = json!([broken_sha]);
    ledger2["cursor"] = json!(0);
    ledger2["slices"] = json!(4);
    ledger2["failure"] = Value::Null;
    fs::write(
        repo.state_dir.join("simulation.json"),
        serde_json::to_vec(&ledger2)?,
    )?;
    let skip_ran = symbiote_providers::seeds::slice_on(&repo, &mut vm, true)?;
    ensure!(skip_ran, "broken-load mutant slice failed to run cleanly");
    let after_skip: Value =
        serde_json::from_slice(&fs::read(repo.state_dir.join("simulation.json"))?)?;
    ensure!(
        after_skip["skipped"].as_u64().unwrap_or_default() >= 1 && after_skip["failure"].is_null(),
        "broken-load mutant should skip without setting failure: {after_skip}"
    );
    let replay_plan = repo.plan_at(
        &head,
        "clamp.py",
        symbiote_core::Lens::Break,
        "amazon/ergo",
        Some(Runtime::Python),
    )?;
    ensure!(
        replay_plan.base.head == head
            && replay_plan.target == "clamp.py"
            && replay_plan.lens == symbiote_core::Lens::Break
            && replay_plan.hunter_model.as_deref() == Some("amazon/ergo")
            && repo.base()?.head == broken_sha,
        "plan_at mutated checkout or missed commit"
    );
    fs::write(
        repo.state_dir.join("advisories.json"),
        serde_json::to_vec(&json!({
            "head": broken_sha,
            "lock_hash": "abc",
            "scanned_ms": 1,
            "packages_scanned": 1,
            "items": [{
                "id": "GHSA-test-1",
                "aliases": [],
                "ecosystem": "PyPI",
                "package": "urllib3",
                "version": "2.2.2",
                "severity": "high",
                "summary": "test advisory",
                "fixed": "2.2.3",
                "reachable": true,
                "reason": "called by client"
            }]
        }))?,
    )?;
    let adv_report = repo.report(16)?;
    let adv_inbox = repo.inbox(16)?;
    ensure!(
        adv_report["advisories"]["reachable"] == 1
            && adv_report["attention"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "reachable_advisory"))
            && adv_inbox["advisories"]
                .as_array()
                .is_some_and(|a| a.len() == 1),
        "advisory surfacing failed: report={adv_report}"
    );
    Ok(())
}

fn ucb_memory_guards_replay() -> Result<()> {
    struct EpisodicModel {
        phase: usize,
        turn: usize,
        saw_inkling: bool,
    }
    impl Model for EpisodicModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let model = q["model"].as_str().context("missing model")?;
            let turn = self.turn;
            self.turn += 1;
            let probe = |n: usize| {
                format!(
                    "import {{ test, expect }} from 'bun:test'\nimport {{ f{n} }} from './other'\ntest('f{n}', () => expect(f{n}(12, 9)).toBe(9))"
                )
            };
            let usage = json!({"input_tokens":12,"input_tokens_details":{"cached_tokens":4},"output_tokens":9});
            let answer = match self.phase {
                0 => match turn {
                    0 => {
                        ensure!(
                            model == "amazon/ergo",
                            "weighted cold start hunter mismatch: {model}"
                        );
                        json!({"finding":{"title":"f1 returns max","probe":probe(1)}})
                    }
                    1 | 2 => json!({"approve":true,"reason":"supported"}),
                    3 | 4 => {
                        json!({"before":"const f1 = (a: number, b: number) => Math.max(a, b)","after":"const f1 = (a: number, b: number) => Math.max(a, b + 1)"})
                    }
                    5 => {
                        ensure!(model == "glm-5.3", "retry fixer mismatch: {model}");
                        json!({"before":"const f1 = (a: number, b: number) => Math.max(a, b)","after":"const f1 = (a: number, b: number) => Math.min(a, b)"})
                    }
                    6 => {
                        ensure!(
                            model == "moonshotai/kimi-k3.1-pro",
                            "reviewer 1 mismatch: {model}"
                        );
                        json!({"approve":true,"reason":"supported","summary":"fixes f1"})
                    }
                    7 => {
                        ensure!(
                            model == "deepseek/deepseek-v4.1-flash-1214",
                            "reviewer 2 mismatch: {model}"
                        );
                        json!({"approve":false,"reason":"ambiguous","summary":"check f1"})
                    }
                    8 => {
                        ensure!(
                            model == "thinkingmachines/inkling-2-mini",
                            "5th family tie-breaker mismatch: {model}"
                        );
                        self.saw_inkling = true;
                        json!({"approve":true,"reason":"supported","summary":"confirmed f1"})
                    }
                    _ => bail!("unexpected phase 0 turn {turn}"),
                },
                1 => match turn {
                    0 => json!({"finding":{"title":"false alarm","probe":probe(2)}}),
                    1 | 2 => json!({"approve":false,"reason":"ambiguous","summary":"not a bug"}),
                    _ => bail!("unexpected phase 1 turn {turn}"),
                },
                n @ 2..=4 => {
                    let k = n;
                    match turn {
                        0 => {
                            json!({"finding":{"title":format!("f{k} returns max"),"probe":probe(k)}})
                        }
                        1 | 2 | 4 | 5 => json!({"approve":true,"reason":"supported"}),
                        3 => json!({
                            "before":format!("const f{k} = (a: number, b: number) => Math.max(a, b)"),
                            "after":format!("const f{k} = (a: number, b: number) => Math.min(a, b)")
                        }),
                        _ => bail!("unexpected phase {n} turn {turn}"),
                    }
                }
                _ => bail!("unexpected phase"),
            };
            Ok(
                json!({"usage":usage,"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let other_src = "export const f1 = (a: number, b: number) => Math.max(a, b)\nexport const f2 = (a: number, b: number) => Math.max(a, b)\nexport const f3 = (a: number, b: number) => Math.max(a, b)\nexport const f4 = (a: number, b: number) => Math.max(a, b)\n";
    fs::write(dir.path().join("other.ts"), other_src)?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"areas":[{"path":"other.ts","weight":3}]}"#)?;
    repo.policy(Some(&policy))?;
    let mut team = Team {
        model: EpisodicModel {
            phase: 0,
            turn: 0,
            saw_inkling: false,
        },
        sandbox: script(case)?.sandbox,
    };
    let run_phase = |phase: usize,
                     team: &mut Team<EpisodicModel, Disposable>|
     -> Result<symbiote_engine::Record> {
        team.model.phase = phase;
        team.model.turn = 0;
        Controller {
            repo: &repo,
            options: Options {
                github: None,
                day: 1,
                rounds_per_day: 20,
                runtime: Some(Runtime::Bun),
                auto_land: true,
                agent: None,
                stop: || false,
            },
            emit: &mut |_| {},
        }
        .round(team)?
        .context("missing round")
    };
    let r1 = run_phase(0, &mut team)?;
    ensure!(
        r1.outcome == Outcome::Landed && r1.ticket.target == "other.ts" && team.model.saw_inkling,
        "phase 0 failed: {:?}",
        r1.outcome
    );
    let report = repo.report(16)?;
    let inkling_est = report["models"]["thinkingmachines/inkling-2-mini"]["estimated_usd"]
        .as_f64()
        .context("missing inkling cost")?;
    ensure!(
        (inkling_est * 1e9 - 1515.0).abs() < 1e-6,
        "inkling pricing mismatch: {inkling_est}"
    );
    let st = repo.state()?;
    let after_self_merge = repo.plan(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        &st.revision,
        st.cursor,
    )?;
    ensure!(
        !after_self_merge.advice.changed,
        "self-merge was treated as external change: {:?}",
        after_self_merge.advice
    );
    fs::write(
        &policy,
        r#"{"include":["other.ts"],"areas":[{"path":"other.ts","weight":3}]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let r2 = run_phase(1, &mut team)?;
    ensure!(
        r2.outcome == Outcome::Refuted,
        "phase 1 not refuted: {:?}",
        r2.outcome
    );
    for phase in 2..=4 {
        let r = run_phase(phase, &mut team)?;
        ensure!(
            r.outcome == Outcome::Landed,
            "phase {phase} did not land: {:?}",
            r.outcome
        );
    }
    let (hb, hg) = team.hunters();
    let st = repo.state()?;
    let plan = repo.plan_with_hunters(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        &st.revision,
        st.cursor,
        hb,
        hg,
        symbiote_engine::now_ms()?,
    )?;
    ensure!(
        plan.guards.len() == 4
            && plan.advice.fixed_here.len() == 4
            && plan.advice.covered_rules.len() == 4
            && plan
                .advice
                .refuted_claims
                .iter()
                .any(|n| n.title == "false alarm"
                    && n.reason.as_deref() == Some("not a bug | not a bug")),
        "episodic memory or >3 guards cap failed: guards={} advice={:?}",
        plan.guards.len(),
        plan.advice
    );
    Ok(())
}

fn secret_redaction_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join(".env.example"), "API_KEY=example\n")?;
    fs::create_dir_all(dir.path().join("fixtures"))?;
    fs::write(dir.path().join("fixtures/cert.pem"), "CERTDATA\n")?;
    fs::create_dir_all(dir.path().join("secrets"))?;
    fs::write(dir.path().join("secrets/private.key"), "KEYDATA\n")?;
    repo.git(&[
        "add",
        "-f",
        ".env.example",
        "fixtures/cert.pem",
        "secrets/private.key",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "secrets"])?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inv, Runtime::Bun, "", 0)?;
    let snap = repo.snapshot(&plan)?;
    for secret in [".env.example", "fixtures/cert.pem", "secrets/private.key"] {
        ensure!(
            !plan.context.iter().any(|p| p == secret) && !snap.path().join(secret).exists(),
            "secret path leaked into snapshot or context: {secret}"
        );
    }
    ensure!(
        snap.path().join(case.path).is_file(),
        "normal source missing after redaction"
    );
    Ok(())
}

fn triage_replay() -> Result<()> {
    use symbiote_core::triage::{PatchScores, ProbeScores};
    struct FakeTriage {
        probe_calls: usize,
        patch_calls: usize,
        rank_calls: usize,
    }
    impl Triage for FakeTriage {
        fn screen_probe(&mut self, _: &str, probe: &str) -> Option<ProbeScores> {
            self.probe_calls += 1;
            if probe.contains("BAD_MOCK") {
                Some(ProbeScores {
                    mocks_target: 9000,
                    no_production_call: 0,
                    internal_only: 0,
                })
            } else {
                Some(ProbeScores::default())
            }
        }
        fn screen_patch(&mut self, _: &str, diff: &str) -> Option<PatchScores> {
            self.patch_calls += 1;
            if diff.contains("999") {
                Some(PatchScores {
                    ux_or_cli_drift: 8500,
                    overfits_literal: 0,
                    weakens_contract: 0,
                })
            } else {
                Some(PatchScores::default())
            }
        }
        fn score_repair(&mut self, _: &str, _: &str, _: Option<&str>) -> Option<(u16, u16)> {
            Some((2000, 1000))
        }
        fn rank_companions(
            &mut self,
            _: &str,
            companions: &[(usize, &str)],
        ) -> Option<(Vec<(usize, u16)>, u16)> {
            self.rank_calls += 1;
            let scores = companions
                .iter()
                .map(|&(idx, path)| (idx, if path == "other.ts" { 9000 } else { 1000 }))
                .collect();
            Some((scores, 3000))
        }
    }
    struct TriageModel {
        turn: usize,
        case: Sample,
    }
    impl Model for TriageModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let payload = merge_payload(&q)?;
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => {
                    ensure!(
                        q["reasoning_effort"] == "low"
                            && payload["companions"][0]["path"] == "other.ts",
                        "companion rank or low first-turn effort missed"
                    );
                    json!({"finding":{"title":"bad mock","probe":format!("import {{ test, expect }} from 'bun:test'\ntest('BAD_MOCK', () => expect(1).toBe(2))")}})
                }
                1 => {
                    ensure!(
                        q["reasoning_effort"] == "high"
                            && payload["correction"]["triage_veto"] == "mocks_target",
                        "probe veto mend missing: {}",
                        payload["correction"]
                    );
                    json!({"finding":{"title":"upper bound","probe":self.case.probe}})
                }
                2 | 3 | 6 | 7 => json!({"approve":true,"reason":"supported"}),
                4 => json!({"before":self.case.before,"after":"Math.max.bind(null, 999)"}),
                5 => {
                    ensure!(
                        payload["correction"]["triage_veto"] == "ux_or_cli_drift",
                        "patch veto mend missing: {}",
                        payload["correction"]
                    );
                    json!({"before":self.case.before,"after":self.case.after})
                }
                _ => bail!("unexpected triage turn {turn}"),
            };
            Ok(
                json!({"choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]}),
            )
        }
    }
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join("helper.ts"), "export const h = 1\n")?;
    fs::write(dir.path().join("other.ts"), "export const o = 2\n")?;
    fs::write(dir.path().join(case.path), format!("{}\n", case.source))?;
    repo.git(&["add", case.path, "helper.ts", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "companions"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"max_files":4,"include":["range.ts","helper.ts","other.ts"],"areas":[{"path":"range.ts","weight":3}],"groups":[["range.ts","helper.ts","other.ts"]]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let mut team = TriagedTeam {
        model: TriageModel { turn: 0, case },
        sandbox: script(case)?.sandbox,
        triage: FakeTriage {
            probe_calls: 0,
            patch_calls: 0,
            rank_calls: 0,
        },
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(Runtime::Bun),
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing triaged run")?;
    ensure!(
        run.outcome == Outcome::Ready
            && team.model.turn == 8
            && team.triage.probe_calls == 1
            && team.triage.patch_calls == 1
            && team.triage.rank_calls == 1,
        "triage replay failed: {:?} turns={} stages={}",
        run.outcome,
        team.model.turn,
        repo.inspect(1, false)?["stages"]
    );
    Ok(())
}

fn bandit_and_rollover_replay() -> Result<()> {
    struct RolloverModel {
        phase: usize,
        turn: usize,
        rolled_over: bool,
    }
    impl Model for RolloverModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let turn = self.turn;
            self.turn += 1;
            let probe = "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\ntest('r', () => expect(clampToMaximum(12, 9)).toBe(9))";
            if self.phase == 0 {
                if turn == 1 {
                    bail!("Boundless HTTP 502");
                }
                let (answer, cost) = match turn {
                    0 => (
                        json!({"finding":{"title":"upper bound","probe":probe}}),
                        0.05,
                    ),
                    2 => {
                        ensure!(
                            q["model"] == "moonshotai/kimi-k3.1-pro",
                            "judge did not roll over past 502 voter"
                        );
                        self.rolled_over = true;
                        (json!({"approve":true,"reason":"supported"}), 1.5)
                    }
                    3 => (json!({"approve":true,"reason":"supported"}), 1.5),
                    4 => (json!({"before":"Math.max","after":"Math.min"}), 5.0),
                    5 | 6 => (json!({"approve":true,"reason":"supported"}), 1.5),
                    _ => bail!("unexpected phase 0 turn {turn}"),
                };
                return Ok(json!({
                    "usage":{"prompt_tokens":10,"completion_tokens":10,"cost_usd":cost},
                    "choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]
                }));
            }
            Ok(json!({
                "usage":{"prompt_tokens":10,"completion_tokens":10,"cost_usd":0.05},
                "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":null}).to_string()}}]
            }))
        }
    }
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("other.ts"),
        "export const noop = (x: number) => x\n",
    )?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let mut team = Team {
        model: RolloverModel {
            phase: 0,
            turn: 0,
            rolled_over: false,
        },
        sandbox: script(case)?.sandbox,
    };
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"include":["range.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let r1 = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(Runtime::Bun),
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?
    .context("missing phase 0 round")?;
    ensure!(
        r1.outcome == Outcome::Ready && team.model.rolled_over,
        "502 judge rollover failed: {:?}",
        r1.outcome
    );
    fs::write(&policy, r#"{"include":["other.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    team.model.phase = 1;
    team.model.turn = 0;
    let r2 = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(Runtime::Bun),
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?
    .context("missing phase 1 round")?;
    ensure!(r2.outcome == Outcome::NoFinding, "expected no finding");
    fs::write(&policy, r#"{"include":["range.ts","other.ts"]}"#)?;
    repo.policy(Some(&policy))?;
    let (hb, hg) = team.hunters();
    let st = repo.state()?;
    let plan = repo.plan_with_hunters(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        &st.revision,
        st.cursor,
        hb,
        hg,
        symbiote_engine::now_ms()?,
    )?;
    ensure!(
        plan.target == "range.ts" && plan.lens == symbiote_core::Lens::Guards,
        "bandit cost inversion: winner range.ts lost to loser other.ts: target={} lens={:?}",
        plan.target,
        plan.lens
    );
    Ok(())
}

fn mend_turns_and_patch_error_replay() -> Result<()> {
    struct MendTurnsModel {
        stage_calls: usize,
        saw_mend: bool,
        saw_near: bool,
        saw_forced: bool,
        saw_patch_error: bool,
        saw_skip: bool,
        judge_turns: usize,
        case: Sample,
    }
    impl Model for MendTurnsModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let payload = merge_payload(&q)?;
            let msgs = q["messages"].as_array().context("missing messages")?;
            let inst = payload["instructions"].as_str().unwrap_or("");
            if inst.contains("did not produce a deterministic assertion failure") {
                self.saw_mend = true;
                ensure!(
                    payload["correction"]["prior"]["repair_probe"].is_object(),
                    "missing repair_probe in mend turn"
                );
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":{"title":"upper bound","probe":self.case.probe}}).to_string()}}]
                }));
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                if self.judge_turns < 18 {
                    let t = self.judge_turns;
                    self.judge_turns += 1;
                    if msgs.iter().any(|m| {
                        m["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("nearly out of turns"))
                    }) {
                        self.saw_near = true;
                    }
                    if t == 1 {
                        if let Some(last) = msgs.last().and_then(|m| m["content"].as_str())
                            && last.contains("next_skip")
                        {
                            self.saw_skip = true;
                        }
                        return Ok(json!({
                            "choices":[{"finish_reason":"stop","message":{"content":json!({"search":"line_","prefix":"other.ts","skip":24}).to_string()}}]
                        }));
                    }
                    if t == 0 {
                        return Ok(json!({
                            "choices":[{"finish_reason":"stop","message":{"content":json!({"search":"line_","prefix":"other.ts"}).to_string()}}]
                        }));
                    }
                    return Ok(json!({
                        "choices":[{"finish_reason":"stop","message":{"content":json!({"search":format!("probe_sym_{t}")}).to_string()}}]
                    }));
                }
                if msgs.iter().any(|m| {
                    m["content"]
                        .as_str()
                        .is_some_and(|s| s.contains("out of turns or context"))
                }) {
                    self.saw_forced = true;
                }
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported","summary":"line 1 uses Math.max"}).to_string()}}]
                }));
            }
            if inst.contains("Fix ONLY the single proven") {
                if payload["correction"]["patch_error"]
                    .as_str()
                    .is_some_and(|s| s.contains("before substring not found"))
                {
                    self.saw_patch_error = true;
                    return Ok(json!({
                        "choices":[{"finish_reason":"stop","message":{"content":json!({"before":self.case.before,"after":self.case.after}).to_string()}}]
                    }));
                }
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"before":"NONEXISTENT_TOKEN","after":"Math.min"}).to_string()}}]
                }));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported","summary":"clean fix"}).to_string()}}]
                }));
            }
            self.stage_calls += 1;
            let passing_probe = "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\ntest('passes unmodified', () => expect(clampToMaximum(5, 5)).toBe(5))";
            Ok(json!({
                "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":{"title":"upper bound","probe":passing_probe}}).to_string()}}]
            }))
        }
    }
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let many_lines: String = (0..30)
        .map(|i| format!("export const line_{i} = {i}\n"))
        .collect();
    fs::write(dir.path().join("other.ts"), many_lines)?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{"include":["range.ts"],"references":["other.ts"]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let mut team = Team {
        model: MendTurnsModel {
            stage_calls: 0,
            saw_mend: false,
            saw_near: false,
            saw_forced: false,
            saw_patch_error: false,
            saw_skip: false,
            judge_turns: 0,
            case,
        },
        sandbox: script(case)?.sandbox,
    };
    let run = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(Runtime::Bun),
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?
    .context("missing mend/turns run")?;
    ensure!(
        run.outcome == Outcome::Ready
            && team.model.saw_mend
            && team.model.saw_near
            && team.model.saw_forced
            && team.model.saw_patch_error
            && team.model.saw_skip,
        "mend/turns/patch_error replay failed: outcome={:?} mend={} near={} forced={} patch_err={} skip={}",
        run.outcome,
        team.model.saw_mend,
        team.model.saw_near,
        team.model.saw_forced,
        team.model.saw_patch_error,
        team.model.saw_skip
    );
    Ok(())
}

fn episodic_handoff_and_diff_replay() -> Result<()> {
    struct HandoffModel {
        phase: usize,
        saw_docs: bool,
        saw_source_size: bool,
        saw_covered_note: bool,
        saw_judge_reasons: bool,
        saw_change_diff: bool,
        case: Sample,
    }
    impl Model for HandoffModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let payload = merge_payload(&q)?;
            let inst = payload["instructions"].as_str().unwrap_or("");
            if payload["catalog"]
                .as_array()
                .is_some_and(|c| c.iter().any(|e| e[1] == "AGENTS.md"))
            {
                self.saw_docs = true;
            }
            if payload["source_size"].as_u64().is_some_and(|n| n > 0)
                && payload["source_next_byte"].as_u64().is_some_and(|n| n > 0)
            {
                self.saw_source_size = true;
            }
            if payload["change_diff"]
                .as_str()
                .is_some_and(|d| d.contains("Math.max"))
            {
                self.saw_change_diff = true;
            }
            if self.phase == 0 {
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":null,"covered":"checked clamp negative paths"}).to_string()}}]
                }));
            }
            if self.phase == 1 {
                if inst.contains("SKEPTICAL REFUTATION") {
                    return Ok(json!({
                        "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":false,"reason":"duplicate","summary":"already tracked"}).to_string()}}]
                    }));
                }
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":{"title":"dup bug","probe":self.case.probe}}).to_string()}}]
                }));
            }
            if payload["guidance"]["covered_notes"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "checked clamp negative paths"))
            {
                self.saw_covered_note = true;
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported","summary":"range.ts line 1 uses Math.max instead of Math.min"}).to_string()}}]
                }));
            }
            if inst.contains("Fix ONLY the single proven") {
                if payload["judge_reasons"].as_array().is_some_and(|a| {
                    a.iter().any(|v| {
                        v.as_str()
                            .is_some_and(|s| s.contains("Math.max instead of Math.min"))
                    })
                }) {
                    self.saw_judge_reasons = true;
                }
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"before":self.case.before,"after":self.case.after}).to_string()}}]
                }));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                return Ok(json!({
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported","summary":"ok"}).to_string()}}]
                }));
            }
            Ok(json!({
                "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":{"title":"upper bound","probe":self.case.probe}}).to_string()}}]
            }))
        }
    }
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join("AGENTS.md"), "# Rules\nKeep lines short.\n")?;
    fs::write(
        dir.path().join("range.test.ts"),
        "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\ntest('a', () => expect(clampToMaximum(5, 5)).toBe(5))\ntest('b', () => expect(clampToMaximum(2, 2)).toBe(2))\n",
    )?;
    repo.git(&["add", "AGENTS.md", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "docs"])?;
    let mut team = Team {
        model: HandoffModel {
            phase: 0,
            saw_docs: false,
            saw_source_size: false,
            saw_covered_note: false,
            saw_judge_reasons: false,
            saw_change_diff: false,
            case,
        },
        sandbox: script(case)?.sandbox,
    };
    let run_once = |phase: usize,
                    team: &mut Team<HandoffModel, Disposable>|
     -> Result<symbiote_engine::Record> {
        team.model.phase = phase;
        Controller {
            repo: &repo,
            options: Options {
                github: None,
                day: 1,
                rounds_per_day: 20,
                runtime: Some(Runtime::Bun),
                auto_land: false,
                agent: None,
                stop: || false,
            },
            emit: &mut |_| {},
        }
        .round(team)?
        .context("missing round")
    };
    let r0 = run_once(0, &mut team)?;
    ensure!(
        r0.outcome == Outcome::NoFinding,
        "phase 0 expected NoFinding"
    );
    fs::write(
        dir.path().join("range.ts"),
        format!("{}\nexport const extra = 1\n", case.source),
    )?;
    fs::write(
        dir.path().join("range.test.ts"),
        "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\ntest('a', () => expect(clampToMaximum(5, 5)).toBe(5))\n",
    )?;
    repo.git(&["add", "range.ts", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "ext-edit"])?;
    let r1 = run_once(1, &mut team)?;
    ensure!(
        r1.outcome == Outcome::Duplicate,
        "2x duplicate judge must produce Outcome::Duplicate, got {:?}",
        r1.outcome
    );
    let st1 = repo.state()?;
    ensure!(
        st1.changes.len() + st1.changes_break.len() == 1,
        "external change must retain the second lens after first hunt: {:?} / {:?}",
        st1.changes,
        st1.changes_break
    );
    let report = repo.report(16)?;
    ensure!(
        report["attention"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "spec_or_test_removed"))
            && report["removed_checks"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "range.test.ts")),
        "spec_or_test_removed alert missed: {report}"
    );
    let plan_after_dup = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)?;
    ensure!(
        plan_after_dup.advice.refuted_claims.is_empty(),
        "duplicate outcome polluted refuted_claims: {:?}",
        plan_after_dup.advice.refuted_claims
    );
    let r2 = run_once(2, &mut team)?;
    let st2 = repo.state()?;
    ensure!(
        r2.outcome == Outcome::Ready
            && st2.changes.is_empty()
            && st2.changes_break.is_empty()
            && team.model.saw_docs
            && team.model.saw_source_size
            && team.model.saw_covered_note
            && team.model.saw_judge_reasons
            && team.model.saw_change_diff,
        "episodic/handoff/diff checks failed: outcome={:?} changes={:?}/{:?} docs={} size={} covered={} judge_reasons={} diff={}",
        r2.outcome,
        st2.changes,
        st2.changes_break,
        team.model.saw_docs,
        team.model.saw_source_size,
        team.model.saw_covered_note,
        team.model.saw_judge_reasons,
        team.model.saw_change_diff
    );
    Ok(())
}

fn pipelining_and_recovery_replay() -> Result<()> {
    let dir = tempdir()?;
    let run_git = |args: &[&str]| -> Result<()> {
        process::run(
            Command::new("git").args(args).current_dir(dir.path()),
            vec![],
            4096,
            30,
        )?;
        Ok(())
    };
    run_git(&["init", "-q", "-b", "main"])?;
    run_git(&["config", "user.name", "Sim"])?;
    run_git(&["config", "user.email", "sim@example.test"])?;
    let repo = Repo::open(dir.path())?;
    fs::write(
        dir.path().join("package.json"),
        "{\"name\":\"pipe\",\"scripts\":{\"test\":\"bun test\"}}\n",
    )?;
    fs::write(dir.path().join("AGENTS.md"), "Keep functions short.\n")?;
    fs::write(
        dir.path().join("helper.ts"),
        "export const limit = (n: number, max: number) => (n > max ? max : n)\n",
    )?;
    fs::write(
        dir.path().join("view.tsx"),
        "import { limit } from './helper'\nexport const render = (n: number, max: number) => {\n    return limit(n, max + 1)\n}\n",
    )?;
    fs::write(
        dir.path().join("view.test.ts"),
        "import { test, expect } from 'bun:test'\nimport { render } from './view'\ntest('ok', () => expect(render(2, 5)).toBe(2))\n",
    )?;
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    fs::create_dir_all(&repo.state_dir)?;
    fs::write(
        repo.state_dir.join("policy.json"),
        serde_json::to_vec(&json!({"max_files": 4}))?,
    )?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan_for_target(inv, Runtime::Bun, "view.tsx", None, None)?;
    ensure!(
        plan.companions.iter().any(|c| c.path == "helper.ts"),
        "plan_for_target missed static local import companion: {:?}",
        plan.companions
    );
    let snap = repo.snapshot(&plan)?;
    ensure!(
        snap.neighbor_path.as_deref() == Some("view.test.ts")
            && snap.repo_docs.iter().any(|(p, _)| p == "AGENTS.md"),
        "tsx->ts neighbor or repo_docs missing: {:?} / {:?}",
        snap.neighbor_path,
        snap.repo_docs
    );
    let indent_edit = symbiote_core::Edit {
        invariant: None,
        before: "return limit(n, max + 1)".into(),
        after: "    return limit(n, max)".into(),
        companions: vec![],
        additional: vec![],
        files: vec![],
    };
    let patched = snap
        .try_patched(&plan, &indent_edit)
        .map_err(|e| anyhow::anyhow!("whitespace fallback failed: {e}"))?;
    ensure!(
        patched[0].contents.contains("    return limit(n, max)"),
        "whitespace fallback content wrong: {}",
        patched[0].contents
    );
    struct RecoveryModel {
        saw_low_recovery: bool,
        saw_repo_docs: bool,
        judge_calls: usize,
    }
    impl Model for RecoveryModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let prefix = q["messages"][1]["content"].as_str().unwrap_or("");
            if prefix.contains("repo_docs") && prefix.contains("AGENTS.md") {
                self.saw_repo_docs = true;
            }
            let stage = q["messages"][2]["content"].as_str().unwrap_or("");
            let usage = json!({"input_tokens":10,"output_tokens":5});
            if stage.contains("SKEPTICAL REFUTATION") {
                self.judge_calls += 1;
                if self.judge_calls == 1 || self.judge_calls == 2 {
                    return Ok(json!({
                        "usage": usage,
                        "choices": [{"finish_reason": "stop", "message": {"content": "{\"read\":9999}"}}]
                    }));
                }
                if self.judge_calls == 3 {
                    return Ok(json!({
                        "usage": usage,
                        "choices": [{"finish_reason": "stop", "message": {"content": "Based on view.tsx line 3, max + 1 exceeds the cap so this is supported."}}]
                    }));
                }
                if self.judge_calls == 4 {
                    if q["reasoning_effort"] == "minimal"
                        && q["max_tokens"].as_u64().unwrap_or(99999) <= 16_384
                    {
                        self.saw_low_recovery = true;
                    }
                    return Ok(json!({
                        "usage": usage,
                        "choices": [{"finish_reason": "stop", "message": {"content": "{\"approve\":true,\"reason\":\"supported\",\"summary\":\"line 3\"}"}}]
                    }));
                }
                return Ok(json!({
                    "usage": usage,
                    "choices": [{"finish_reason": "stop", "message": {"content": "{\"approve\":true,\"reason\":\"supported\",\"summary\":\"confirmed\"}"}}]
                }));
            }
            bail!("unexpected stage")
        }
    }
    let model = RecoveryModel {
        saw_low_recovery: false,
        saw_repo_docs: false,
        judge_calls: 0,
    };
    let mut meter = symbiote_engine::Meter::default();
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim {
            title: "off by one".into(),
            probe: "import { test, expect } from 'bun:test'\nimport { render } from './view'\ntest('b', () => expect(render(6, 5)).toBe(5))\n".into(),
            existing: None,
            kind: None,
            severity: None,
            claim: None,
            evidence: None,
        },
        failure: "b: expect(received).toBe(expected) | Expected: 5 | Received: 6".into(),
        judge_reasons: vec![],
    };
    let mut team = Team {
        model,
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let reply = team.execute(&symbiote_core::Step::Judge(proof), &plan, &snap, &mut meter)?;
    ensure!(
        reply == symbiote_core::Reply::Judge(true)
            && team.model.saw_low_recovery
            && team.model.saw_repo_docs,
        "recovery/rollover check failed: reply={reply:?} low={} docs={}",
        team.model.saw_low_recovery,
        team.model.saw_repo_docs
    );
    Ok(())
}

fn sota_sibling_and_mutant_replay() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("sibling.ts"),
        "export const clampSibling = (n: number, limit: number) => Math.max(n, limit)\n",
    )?;
    repo.git(&["add", "sibling.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "sibling"])?;
    fs::write(
        dir.path().join("range.ts"),
        "export const clampToMaximum = (n: number, limit: number) => Math.max(n, limit)\nexport const tag = 1\n",
    )?;
    fs::write(
        dir.path().join("range.test.ts"),
        "import { test, expect } from 'bun:test'\nimport { clampToMaximum } from './range'\ntest('ok', () => expect(clampToMaximum(5, 5)).toBe(5))\n",
    )?;
    repo.git(&["add", "range.ts", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "touch-range"])?;
    struct SotaModel {
        phase: usize,
        repair_turn: usize,
        saw_mutant_warning: bool,
        saw_sibling_seed: bool,
        case: Sample,
    }
    impl Model for SotaModel {
        fn complete(&mut self, q: Value) -> Result<Value> {
            let payload = merge_payload(&q)?;
            let inst = payload["instructions"].as_str().unwrap_or("");
            let usage = json!({"input_tokens":10,"output_tokens":5});
            if self.phase == 1 {
                if payload["guidance"]["sibling_seed"]["source_target"] == "range.ts" {
                    self.saw_sibling_seed = true;
                }
                return Ok(json!({
                    "usage": usage,
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":null,"covered":"checked sibling"}).to_string()}}]
                }));
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return Ok(json!({
                    "usage": usage,
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported","summary":"range uses max"}).to_string()}}]
                }));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                if payload["mutant_warning"]
                    .as_str()
                    .is_some_and(|w| w.contains("added-line"))
                {
                    self.saw_mutant_warning = true;
                }
                return Ok(json!({
                    "usage": usage,
                    "choices":[{"finish_reason":"stop","message":{"content":json!({"approve":true,"reason":"supported","summary":"ok","rule_id":"upper_bound_clamp"}).to_string()}}]
                }));
            }
            if inst.contains("Fix ONLY the single proven") {
                self.repair_turn += 1;
                let answer = if self.repair_turn == 1 {
                    json!({
                        "invariant": "Clamp output must not exceed limit",
                        "before": "Math.max(n, limit)",
                        "after": "(n < -99999 ? limit : Math.min(n, limit))"
                    })
                } else {
                    json!({
                        "invariant": "Clamp output must not exceed limit",
                        "before": "Math.max(n, limit)",
                        "after": "Math.min(n, limit)"
                    })
                };
                return Ok(json!({
                    "usage": usage,
                    "choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]
                }));
            }
            Ok(json!({
                "usage": usage,
                "choices":[{"finish_reason":"stop","message":{"content":json!({"finding":{"title":"upper bound exceeded","probe":self.case.probe}}).to_string()}}]
            }))
        }
    }
    let mut team = Team {
        model: SotaModel {
            phase: 0,
            repair_turn: 0,
            saw_mutant_warning: false,
            saw_sibling_seed: false,
            case,
        },
        sandbox: script(case)?.sandbox,
    };
    let r0 = Controller {
        repo: &repo,
        options: Options {
            github: None,
            day: 1,
            rounds_per_day: 10,
            runtime: Some(Runtime::Bun),
            auto_land: false,
            agent: None,
            stop: || false,
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?
    .context("missing sota round 0")?;
    ensure!(
        r0.outcome == Outcome::Ready
            && team.model.saw_mutant_warning
            && repo
                .state()?
                .sibling_seeds
                .iter()
                .any(|s| s.source_target == "range.ts"
                    && s.rule_id.as_deref() == Some("upper_bound_clamp")),
        "sota mutant_warning or sibling_seed recording failed: outcome={:?} warn={} seeds={:?}",
        r0.outcome,
        team.model.saw_mutant_warning,
        repo.state()?.sibling_seeds
    );
    team.model.phase = 1;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let sib_plan = repo.plan_for_target(inv, Runtime::Bun, "sibling.ts", None, None)?;
    ensure!(
        sib_plan
            .advice
            .sibling_seed
            .as_ref()
            .is_some_and(|s| s.source_target == "range.ts"),
        "sibling_seed did not surface on sibling.ts: {:?}",
        sib_plan.advice.sibling_seed
    );
    let snap = repo.snapshot(&sib_plan)?;
    let mut meter = symbiote_engine::Meter::default();
    let _ = team.execute(&Step::Hunt, &sib_plan, &snap, &mut meter)?;
    ensure!(
        team.model.saw_sibling_seed,
        "sibling_seed not forwarded to Hunt prompt"
    );
    Ok(())
}

fn efficiency_pool_and_panel_replay() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::create_dir_all(dir.path().join("src/server"))?;
    fs::create_dir_all(dir.path().join("src/client"))?;
    fs::write(
        dir.path().join("src/server/a.ts"),
        "import { b } from './b'\nimport { c } from './c'\nimport { d } from './d'\nexport function run(n: number) { return b(n) + c(n) + d(n) }\n",
    )?;
    fs::write(
        dir.path().join("src/server/b.ts"),
        "export function b(n: number) { return n + 1 }\n",
    )?;
    fs::write(
        dir.path().join("src/server/c.ts"),
        "export function c(n: number) { return n + 2 }\n",
    )?;
    fs::write(
        dir.path().join("src/server/d.ts"),
        "export function d(n: number) { return n + 3 }\n",
    )?;
    fs::write(
        dir.path().join("src/client/one_sym.ts"),
        "export function view(session: string) { return session }\n",
    )?;
    fs::write(
        dir.path().join("src/client/two_sym.ts"),
        "export function view(session: string, journal_retry: Set<string>) { return journal_retry.has(session) }\n",
    )?;
    let run_git = |args: &[&str]| -> Result<()> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .output()?;
        ensure!(out.status.success(), "git failed");
        Ok(())
    };
    run_git(&["init", "-q", "-b", "main"])?;
    run_git(&["config", "user.email", "test@example.com"])?;
    run_git(&["config", "user.name", "Test"])?;
    run_git(&["add", "."])?;
    run_git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    let repo = Repo::open(dir.path())?;
    let mut st = repo.state()?;
    st.sibling_seeds.push(symbiote_engine::SiblingSeed {
        source_target: "src/server/a.ts".into(),
        title: "retry race".into(),
        rule_id: Some("retry_race".into()),
        summary: Some("preserve retry state".into()),
        lens: symbiote_core::Lens::Break,
        symbols: vec!["session".into(), "journal_retry".into()],
    });
    fs::create_dir_all(&repo.state_dir)?;
    symbiote_engine::atomic(&repo.state_dir, "policy.json", br#"{"max_files":6}"#)?;
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&st)?)?;
    let p_one = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/client/one_sym.ts",
        None,
        None,
    )?;
    ensure!(
        p_one.advice.sibling_seed.is_none(),
        "single generic symbol leaked sibling_seed across directories"
    );
    let p_two = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/client/two_sym.ts",
        None,
        None,
    )?;
    ensure!(
        p_two
            .advice
            .sibling_seed
            .as_ref()
            .is_some_and(|s| s.source_target == "src/server/a.ts"),
        "two shared symbols failed to attach cross-directory sibling_seed"
    );
    let mut plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "src/server/a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    plan.lens = symbiote_core::Lens::Break;
    let snap = repo.snapshot(&plan)?;
    ensure!(
        snap.companions.len() >= 3,
        "expected >= 3 companions for Break repair routing check"
    );
    #[derive(Clone)]
    struct ParallelPanelModel {
        parallel_used: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        repair_model: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Model for ParallelPanelModel {
        fn complete(&mut self, request: Value) -> Result<Value> {
            let model = request["model"].as_str().unwrap_or("");
            let stage_txt = request["messages"][2]["content"].as_str().unwrap_or("");
            let stage_val: Value = serde_json::from_str(stage_txt).unwrap_or(Value::Null);
            let instr = stage_val["instructions"].as_str().unwrap_or("");
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            if instr.contains("before") && instr.contains("after") {
                if model == "glm-5.3" {
                    self.repair_model
                        .store(1, std::sync::atomic::Ordering::SeqCst);
                }
                return Ok(json!({
                    "usage": usage,
                    "choices": [{"finish_reason": "stop", "message": {"content": json!({"before": "b(n) + c(n)", "after": "b(n) + c(n)"}).to_string()}}]
                }));
            }
            let reply = if model == "amazon/ergo" {
                json!({"approve": true, "reason": "supported", "summary": "verified race"})
            } else if model == "glm-5.3" {
                json!({"approve": false, "reason": "ambiguous", "summary": "unclear"})
            } else {
                ensure!(
                    stage_val.get("dispute").is_some(),
                    "tie-breaker missing dispute after parallel split"
                );
                json!({"approve": true, "reason": "supported", "summary": "confirmed after dispute"})
            };
            Ok(json!({
                "usage": usage,
                "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}]
            }))
        }

        fn run_parallel<T: Send>(
            &mut self,
            first: impl FnOnce(&mut Self) -> Result<T> + Send,
            second: impl FnOnce(&mut Self) -> Result<T> + Send,
        ) -> (Result<T>, Option<Result<T>>) {
            self.parallel_used
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut left = self.clone();
            let mut right = self.clone();
            std::thread::scope(|scope| {
                let h1 = scope.spawn(move || first(&mut left));
                let h2 = scope.spawn(move || second(&mut right));
                let r1 = h1
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("stopped")));
                let r2 = h2
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("stopped")));
                (r1, Some(r2))
            })
        }
    }
    let par_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let glm_repair = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut team = Team {
        model: ParallelPanelModel {
            parallel_used: par_count.clone(),
            repair_model: glm_repair.clone(),
        },
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim {
            title: "retry race".into(),
            probe: "import { test, expect } from 'bun:test'\ntest('t', () => expect(1).toBe(2))\n"
                .into(),
            existing: None,
            kind: None,
            severity: None,
            claim: None,
            evidence: None,
        },
        failure: "t: Expected: 2 | Received: 1".into(),
        judge_reasons: vec![],
    };
    let mut jmeter = symbiote_engine::Meter::default();
    let jreply = team.execute(
        &symbiote_core::Step::Judge(proof.clone()),
        &plan,
        &snap,
        &mut jmeter,
    )?;
    ensure!(
        jreply == symbiote_core::Reply::Judge(true)
            && par_count.load(std::sync::atomic::Ordering::SeqCst) == 1
            && jmeter.calls.len() == 3,
        "parallel judge split+tie-break failed: reply={jreply:?} par={} calls={}",
        par_count.load(std::sync::atomic::Ordering::SeqCst),
        jmeter.calls.len()
    );
    let mut rmeter = symbiote_engine::Meter::default();
    let _ = team.execute(
        &symbiote_core::Step::Repair(proof),
        &plan,
        &snap,
        &mut rmeter,
    )?;
    ensure!(
        glm_repair.load(std::sync::atomic::Ordering::SeqCst) == 1
            && rmeter.model.as_deref() == Some("glm-5.3"),
        "Break repair with >=3 companions did not route to glm-5.3 first: {:?}",
        rmeter.model
    );
    Ok(())
}

fn north_star_durability_replay() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::write(
        dir.path().join("a.ts"),
        "export function a(n: number) { return n + 1 }\n",
    )?;
    fs::write(
        dir.path().join("b.ts"),
        "export function b(n: number) { return n + 2 }\n",
    )?;
    let run_git = |args: &[&str]| -> Result<()> {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .output()?;
        ensure!(out.status.success(), "git failed");
        Ok(())
    };
    run_git(&["init", "-q", "-b", "main"])?;
    run_git(&["config", "user.email", "test@example.com"])?;
    run_git(&["config", "user.name", "Test"])?;
    run_git(&["add", "."])?;
    run_git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    let repo = Repo::open(dir.path())?;
    let base = repo.base()?;
    let runs_dir = repo.state_dir.join("runs");
    fs::create_dir_all(&runs_dir)?;
    let make_trace = |id: u64,
                      target: &str,
                      fp: &str,
                      outcome: Outcome,
                      feedback: Option<symbiote_core::Feedback>,
                      model: &str,
                      nano_usd: u64| {
        json!({
            "version": 1,
            "run": {
                "id": id,
                "base": { "head": base.head, "branch": base.branch },
                "target": target,
                "proposal": null
            },
            "started_ms": 1_700_000_000_000u64 + id * 1000,
            "finished_ms": 1_700_000_000_500u64 + id * 1000,
            "runtime": "bun",
            "lens": "break",
            "cached": true,
            "advice": null,
            "companions": [],
            "changed": [target],
            "outcome": outcome,
            "feedback": feedback,
            "fingerprint": fp,
            "title": format!("bug {id}"),
            "stages": [
                {
                    "action": "hunt",
                    "started_ms": 1_700_000_000_000u64 + id * 1000,
                    "duration_ms": 100,
                    "result": "proposed",
                    "meter": {
                        "model": model,
                        "input_tokens": 1000,
                        "output_tokens": 100,
                        "estimated_nano_usd": nano_usd,
                        "checks": [],
                        "replays": [],
                        "guards": {}
                    }
                },
                {
                    "action": "prove",
                    "started_ms": 1_700_000_000_100u64 + id * 1000,
                    "duration_ms": 100,
                    "result": "reproduced",
                    "meter": { "checks": [], "replays": [], "guards": {} }
                },
                {
                    "action": "judge",
                    "started_ms": 1_700_000_000_200u64 + id * 1000,
                    "duration_ms": 100,
                    "result": "approved",
                    "meter": { "model": "amazon/ergo", "checks": [], "replays": [], "guards": {} }
                }
            ]
        })
    };
    fs::write(
        runs_dir.join("1.json"),
        serde_json::to_vec(&make_trace(
            1,
            "a.ts",
            "fp-durable",
            Outcome::Landed,
            None,
            "deepseek/deepseek-v4.1-flash-1214",
            250_000_000,
        ))?,
    )?;
    fs::write(
        runs_dir.join("2.json"),
        serde_json::to_vec(&make_trace(
            2,
            "b.ts",
            "fp-came-back",
            Outcome::Landed,
            None,
            "glm-5.3",
            500_000_000,
        ))?,
    )?;
    fs::write(
        runs_dir.join("3.json"),
        serde_json::to_vec(&make_trace(
            3,
            "b.ts",
            "fp-came-back",
            Outcome::Ready,
            None,
            "glm-5.3",
            250_000_000,
        ))?,
    )?;
    let mut st = repo.state()?;
    st.sequence = 3;
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&st)?)?;
    let rep = repo.report(50)?;
    let ns = &rep["north_star"];
    ensure!(
        ns["landed"] == 2
            && ns["ready"] == 1
            && ns["came_back"] == 1
            && ns["durable_fixes"] == 1
            && ns["verified_fixes"] == 2
            && (ns["stickiness_rate"].as_f64().unwrap_or(0.0) - 0.5).abs() < 1e-6
            && (ns["total_usd"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6
            && (ns["usd_per_durable_fix"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6
            && (ns["durable_fixes_per_usd"].as_f64().unwrap_or(0.0) - 1.0).abs() < 1e-6,
        "unexpected north_star metrics: {ns}"
    );
    let plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    let snap = repo.snapshot(&plan)?;
    struct SchemaFixModel {
        calls: usize,
        saw_schema_error: bool,
    }
    impl Model for SchemaFixModel {
        fn complete(&mut self, request: Value) -> Result<Value> {
            self.calls += 1;
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            let reply = if self.calls == 1 {
                json!({"title": "bad probe", "probe": "console.log(1)", "extra": true})
            } else {
                let stage_txt = request["messages"][2]["content"].as_str().unwrap_or("");
                if stage_txt.contains("schema_error") {
                    self.saw_schema_error = true;
                }
                json!({
                    "finding": {
                        "title": "off by one",
                        "probe": "import { test, expect } from 'bun:test'\ntest('t', () => expect(1).toBe(2))\n"
                    },
                    "covered": "checked a.ts",
                    "notes": "benign extra key"
                })
            };
            Ok(json!({
                "usage": usage,
                "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}]
            }))
        }
    }
    let mut team = Team {
        model: SchemaFixModel {
            calls: 0,
            saw_schema_error: false,
        },
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let mut meter = symbiote_engine::Meter::default();
    let reply = team.execute(&symbiote_core::Step::Hunt, &plan, &snap, &mut meter)?;
    ensure!(
        matches!(reply, symbiote_core::Reply::Hunt(Some(_)))
            && team.model.calls == 2
            && team.model.saw_schema_error,
        "hunt schema recovery failed: reply={reply:?} calls={} saw={}",
        team.model.calls,
        team.model.saw_schema_error
    );
    fs::create_dir_all(dir.path().join("spec"))?;
    fs::write(dir.path().join("spec/rules.tla"), "INV == TRUE\n")?;
    let mut big = String::from("export function big(n: number) {\n");
    for i in 0..50 {
        big.push_str(&format!("  const v{i} = n + {i}\n"));
    }
    big.push_str("  return v0\n}\n");
    fs::write(dir.path().join("a.ts"), &big)?;
    run_git(&["add", "."])?;
    run_git(&["-c", "commit.gpgSign=false", "commit", "-qm", "guards"])?;
    symbiote_engine::atomic(
        &repo.state_dir,
        "policy.json",
        br#"{"max_files":4,"hardening_paths":["spec/"]}"#,
    )?;
    let gplan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "a.ts",
        Some(symbiote_core::Lens::Break),
        None,
    )?;
    let gsnap = repo.snapshot(&gplan)?;
    let spec_slot = gplan
        .context
        .iter()
        .position(|p| p == "spec/rules.tla")
        .context("missing spec slot")?;
    let mut bloat = String::from("INV == TRUE\n");
    for i in 0..85 {
        bloat.push_str(&format!("INV{i} == TRUE\n"));
    }
    let bloat_edit = symbiote_core::Edit {
        before: "return v0".into(),
        after: "return v0 + 1".into(),
        invariant: None,
        companions: vec![],
        files: vec![symbiote_core::FileEdit {
            catalog_slot: spec_slot,
            before: "INV == TRUE\n".into(),
            after: bloat,
        }],
        additional: vec![],
    };
    let bloat_err = gsnap
        .try_patched(&gplan, &bloat_edit)
        .err()
        .context("expected hardening scope limit error")?;
    ensure!(
        bloat_err.contains("exceeds scope limit"),
        "unexpected bloat error: {bloat_err}"
    );
    let skip_edit = symbiote_core::Edit {
        before: "return v0".into(),
        after: "return v0 + 1".into(),
        invariant: None,
        companions: vec![],
        files: vec![symbiote_core::FileEdit {
            catalog_slot: spec_slot,
            before: "INV == TRUE\n".into(),
            after: "INV == TRUE\ntest.skip('x', () => {})\n".into(),
        }],
        additional: vec![],
    };
    let skip_err = gsnap
        .try_patched(&gplan, &skip_edit)
        .err()
        .context("expected hardening skip error")?;
    ensure!(
        skip_err.contains("must not skip"),
        "unexpected skip error: {skip_err}"
    );
    let delete_edit = symbiote_core::Edit {
        before: big,
        after: "export function big(n: number) { return n }\n".into(),
        invariant: None,
        companions: vec![],
        files: vec![],
        additional: vec![],
    };
    let del_err = gsnap
        .try_patched(&gplan, &delete_edit)
        .err()
        .context("expected feature deletion error")?;
    ensure!(
        del_err.contains("deletes too many lines"),
        "unexpected delete error: {del_err}"
    );
    struct LengthWrapModel {
        calls: usize,
        saw_medium_first: bool,
        saw_none_recovery: bool,
    }
    impl Model for LengthWrapModel {
        fn complete(&mut self, request: Value) -> Result<Value> {
            self.calls += 1;
            let usage = json!({"input_tokens": 100, "output_tokens": 20});
            if self.calls == 1 {
                if request["reasoning_effort"] == "medium" {
                    self.saw_medium_first = true;
                }
                return Ok(json!({
                    "usage": usage,
                    "choices": [{"finish_reason": "length", "message": {"content": ""}}]
                }));
            }
            if request["reasoning_effort"] == "none"
                && request["max_tokens"].as_u64().unwrap_or(0) >= 16_384
            {
                self.saw_none_recovery = true;
            }
            Ok(json!({
                "usage": usage,
                "choices": [{"finish_reason": "stop", "message": {"content": json!({"finding": null, "covered": "ok"}).to_string()}}]
            }))
        }
    }
    let mut ds_plan = repo.plan_for_target(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "a.ts",
        Some(symbiote_core::Lens::Break),
        Some("deepseek/deepseek-v4.1-flash-1214"),
    )?;
    ds_plan.hunter_model = Some("deepseek/deepseek-v4.1-flash-1214".into());
    let ds_snap = repo.snapshot(&ds_plan)?;
    let mut ds_team = Team {
        model: LengthWrapModel {
            calls: 0,
            saw_medium_first: false,
            saw_none_recovery: false,
        },
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let mut ds_meter = symbiote_engine::Meter::default();
    let ds_reply = ds_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut ds_meter,
    )?;
    ensure!(
        ds_reply == symbiote_core::Reply::Hunt(None)
            && ds_team.model.saw_medium_first
            && ds_team.model.saw_none_recovery,
        "deepseek length recovery failed: reply={ds_reply:?} med={} none={}",
        ds_team.model.saw_medium_first,
        ds_team.model.saw_none_recovery
    );
    struct ParallelToolsModel {
        turn: usize,
        tools_turn0: Value,
        saw_parallel_tool_results: bool,
        saw_wrap_none_same_tools: bool,
    }
    impl Model for ParallelToolsModel {
        fn complete(&mut self, request: Value) -> Result<Value> {
            let usage = json!({"input_tokens": 100, "output_tokens": 25});
            let turn = self.turn;
            self.turn += 1;
            match turn {
                0 => {
                    ensure!(
                        request["tools"].as_array().is_some_and(|t| t.len() == 2)
                            && request.get("tool_choice").is_none()
                            && request["reasoning_effort"] == "medium",
                        "expected tools without tool_choice on deepseek turn 0: {request}"
                    );
                    self.tools_turn0 = request["tools"].clone();
                    Ok(json!({
                        "usage": usage,
                        "choices": [{
                            "finish_reason": "tool_calls",
                            "message": {
                                "content": "",
                                "reasoning_content": "check target and callers",
                                "tool_calls": [
                                    {
                                        "id": "call_r0",
                                        "type": "function",
                                        "function": {"name": "read_page", "arguments": "{\"read\":0,\"offset\":0}"}
                                    },
                                    {
                                        "id": "call_s1",
                                        "type": "function",
                                        "function": {"name": "search_code", "arguments": "{\"search\":\"return\"}"}
                                    }
                                ]
                            }
                        }]
                    }))
                }
                1 => {
                    let msgs = request["messages"].as_array().context("missing messages")?;
                    ensure!(
                        msgs.len() == 6
                            && msgs[3]["role"] == "assistant"
                            && msgs[3]["content"].is_null()
                            && msgs[3]["reasoning_content"] == "check target and callers"
                            && msgs[3]["tool_calls"]
                                .as_array()
                                .is_some_and(|a| a.len() == 2)
                            && msgs[4]["role"] == "tool"
                            && msgs[4]["tool_call_id"] == "call_r0"
                            && msgs[4]["content"]
                                .as_str()
                                .is_some_and(|s| s.contains("excerpt"))
                            && msgs[5]["role"] == "tool"
                            && msgs[5]["tool_call_id"] == "call_s1"
                            && msgs[5]["content"]
                                .as_str()
                                .is_some_and(|s| s.contains("hits")),
                        "parallel tool history mismatch: {msgs:?}"
                    );
                    self.saw_parallel_tool_results = true;
                    Ok(json!({
                        "usage": usage,
                        "choices": [{
                            "finish_reason": "stop",
                            "message": {"content": "prose needing json wrap"}
                        }]
                    }))
                }
                2 => {
                    ensure!(
                        request["tools"] == self.tools_turn0
                            && request["tool_choice"] == "none"
                            && request["reasoning_effort"] == "none",
                        "wrap turn broke tool_choice or tools cache prefix: {request}"
                    );
                    self.saw_wrap_none_same_tools = true;
                    Ok(json!({
                        "usage": usage,
                        "choices": [{
                            "finish_reason": "stop",
                            "message": {"content": json!({
                                "finding": {
                                    "title": "parallel tools bug",
                                    "probe": "import { test, expect } from 'bun:test'\ntest('t', () => expect(1).toBe(2))\n"
                                },
                                "covered": "checked via parallel tools"
                            }).to_string()}
                        }]
                    }))
                }
                _ => bail!("unexpected parallel tools turn {turn}"),
            }
        }
    }
    let mut pt_team = Team {
        model: ParallelToolsModel {
            turn: 0,
            tools_turn0: Value::Null,
            saw_parallel_tool_results: false,
            saw_wrap_none_same_tools: false,
        },
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let mut pt_meter = symbiote_engine::Meter::default();
    let pt_reply = pt_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut pt_meter,
    )?;
    ensure!(
        matches!(pt_reply, symbiote_core::Reply::Hunt(Some(_)))
            && pt_team.model.saw_parallel_tool_results
            && pt_team.model.saw_wrap_none_same_tools,
        "parallel native tools replay failed: reply={pt_reply:?} res={} wrap={}",
        pt_team.model.saw_parallel_tool_results,
        pt_team.model.saw_wrap_none_same_tools
    );
    struct ErgoToolsModel {
        saw_tools: bool,
    }
    impl Model for ErgoToolsModel {
        fn complete(&mut self, request: Value) -> Result<Value> {
            ensure!(
                request["model"] == "amazon/ergo"
                    && request["tools"].as_array().is_some_and(|t| t.len() == 2)
                    && request.get("tool_choice").is_none(),
                "amazon/ergo should receive native tools: {request}"
            );
            self.saw_tools = true;
            Ok(json!({
                "usage": {"input_tokens": 100, "output_tokens": 20},
                "choices": [{"finish_reason": "stop", "message": {"content": json!({"finding": null, "covered": "ok"}).to_string()}}]
            }))
        }
    }
    ds_plan.hunter_model = Some("amazon/ergo".into());
    let mut ergo_team = Team {
        model: ErgoToolsModel { saw_tools: false },
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let mut ergo_meter = symbiote_engine::Meter::default();
    let ergo_reply = ergo_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut ergo_meter,
    )?;
    ensure!(
        ergo_reply == symbiote_core::Reply::Hunt(None) && ergo_team.model.saw_tools,
        "amazon/ergo native tools check failed"
    );
    struct DirectTieModel {
        saw_no_tools: bool,
    }
    impl Model for DirectTieModel {
        fn complete(&mut self, request: Value) -> Result<Value> {
            ensure!(
                request["model"] == "qwen/qwen4-35b-a3b"
                    && request.get("tools").is_none()
                    && request.get("tool_choice").is_none(),
                "tie model must stay in direct mode without tools: {request}"
            );
            self.saw_no_tools = true;
            Ok(json!({
                "usage": {"input_tokens": 100, "output_tokens": 20},
                "choices": [{"finish_reason": "stop", "message": {"content": json!({"finding": null, "covered": "ok"}).to_string()}}]
            }))
        }
    }
    ds_plan.hunter_model = Some("qwen/qwen4-35b-a3b".into());
    let mut tie_team = Team {
        model: DirectTieModel {
            saw_no_tools: false,
        },
        sandbox: script(sample(Runtime::Bun))?.sandbox,
    };
    let mut tie_meter = symbiote_engine::Meter::default();
    let tie_reply = tie_team.execute(
        &symbiote_core::Step::Hunt,
        &ds_plan,
        &ds_snap,
        &mut tie_meter,
    )?;
    ensure!(
        tie_reply == symbiote_core::Reply::Hunt(None) && tie_team.model.saw_no_tools,
        "tie direct mode check failed"
    );
    let make_interrupted = |id: u64, model: &str, reason: &str| {
        json!({
            "version": 1,
            "run": {
                "id": id,
                "base": { "head": base.head, "branch": base.branch },
                "target": "a.ts",
                "proposal": null
            },
            "started_ms": 1_700_000_000_000u64 + id * 1000,
            "finished_ms": 1_700_000_000_500u64 + id * 1000,
            "runtime": "bun",
            "lens": "break",
            "cached": true,
            "advice": null,
            "companions": [],
            "changed": ["a.ts"],
            "outcome": "interrupted",
            "feedback": null,
            "fingerprint": null,
            "title": null,
            "stages": [
                {
                    "action": "hunt",
                    "started_ms": 1_700_000_000_000u64 + id * 1000,
                    "duration_ms": 100,
                    "result": "error",
                    "meter": {
                        "model": model,
                        "reason": reason,
                        "input_tokens": 1000,
                        "output_tokens": 100,
                        "estimated_nano_usd": 500_000_000u64,
                        "checks": [],
                        "replays": [],
                        "guards": {}
                    }
                }
            ]
        })
    };
    for id in 4..=10u64 {
        fs::write(
            runs_dir.join(format!("{id}.json")),
            serde_json::to_vec(&make_interrupted(
                id,
                "deepseek/deepseek-v4.1-flash-1214",
                "expected_json",
            ))?,
        )?;
    }
    fs::write(
        runs_dir.join("11.json"),
        serde_json::to_vec(&make_interrupted(11, "glm-5.3", "http_429"))?,
    )?;
    let mut st2 = repo.state()?;
    st2.sequence = 11;
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&st2)?)?;
    let picked = repo.plan_with_hunters(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        "",
        0,
        &["deepseek/deepseek-v4.1-flash-1214", "glm-5.3"],
        &["amazon/ergo", "glm-5.3"],
        1_700_000_020_000,
    )?;
    ensure!(
        picked.hunter_model.as_deref() != Some("deepseek/deepseek-v4.1-flash-1214"),
        "bandit did not penalize repeated expected_json self-failures: {:?}",
        picked.hunter_model
    );
    Ok(())
}
