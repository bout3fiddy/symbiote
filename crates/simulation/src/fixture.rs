use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::{Action, Outcome, Reply, Step};
use symbiote_engine::{
    Bug, Controller, Event, Options, Plan, RUNNER, Repo, Snapshot, Workers, process,
};
use symbiote_providers::{Model, Request, Response, Sandbox, Team};
use tempfile::tempdir;

use crate::samples::{Sample, edits, sample};
use symbiote_engine::{Access, Runtime, connect};

mod advisory;
mod bandit;
mod bench;
mod checks;
mod coverage;
mod database;
mod diagnostic;
mod durability;
mod early;
mod failures;
mod first_run;
mod handoff;
mod handover;
mod hardening;
mod hostile;
mod kinds;
mod leads;
mod learning;
mod memory;
mod model;
mod panel;
mod pipeline;
mod rebase;
mod recovery;
mod redaction;
mod remote;
mod repairs;
mod reported;
mod resume;
mod retries;
mod script;
mod seeds;
mod service;
mod standings;
mod stored;
mod tools;

use script::{Disposable, script};

const FIXTURE_BYTES_MAX: usize = 4 * 1024 * 1024;

pub(super) fn fixture_bytes(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    symbiote_engine::bounded(path.as_ref(), FIXTURE_BYTES_MAX)
}

fn fixture_text(path: impl AsRef<Path>) -> Result<String> {
    Ok(String::from_utf8(fixture_bytes(path)?)?)
}

pub(super) fn keep(repo: &Repo, run: &Value) -> Result<()> {
    assert!(run["run"]["id"].is_u64());
    fs::create_dir_all(&repo.state_dir)?;
    let sql = "INSERT INTO trace (record, proof)
        VALUES (json_remove(?1, '$.evidence'), ?1 -> '$.evidence')";
    let saved = repo.write(sql, [run.to_string()])?;
    assert!(saved <= 1);
    Ok(())
}

fn open_bugs(repo: &Repo, is_tried: bool) -> Result<Vec<Bug>> {
    let sql = "SELECT record FROM bugs
        WHERE closed IS NULL AND NOT is_held AND (tries > 0) = ?1 ORDER BY id";
    repo.read(sql, [is_tried])
}

fn stage_text(q: &Value) -> &str {
    let messages = q["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let mut texts = messages.iter().filter_map(|m| m["content"].as_str());
    texts
        .rfind(|text| text.contains("\"instructions\":"))
        .unwrap_or_default()
}

fn merge_payload(q: &Value) -> Result<Value> {
    let mut base: Value = serde_json::from_str(
        q["messages"][1]["content"]
            .as_str()
            .context("missing payload")?,
    )?;
    if let Ok(Value::Object(stage)) = serde_json::from_str::<Value>(stage_text(q))
        && let Some(obj) = base.as_object_mut()
    {
        for (k, v) in stage {
            obj.insert(k, v);
        }
    }
    Ok(base)
}

fn catalog_slot(payload: &Value, path: &str) -> Result<u64> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let files = payload["catalog"][folder].as_str();
    let mut words = files.context("missing folder in catalog")?.split(' ');
    while let (Some(slot), Some(file)) = (words.next(), words.next()) {
        if file == name {
            return Ok(slot.parse()?);
        }
    }
    bail!("missing {path} in catalog")
}

struct Cut;
impl Workers for Cut {
    fn execute(
        &mut self,
        _: &Step,
        _: &Plan,
        _: &Snapshot,
        _: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        bail!("interrupted")
    }
}

fn empty_repo(root: &Path) -> Result<Repo> {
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
    assert!(
        repo.root.canonicalize()? == root.canonicalize()?,
        "wrong fixture path"
    );
    repo.git(&["config", "user.name", "Symbiote"])?;
    repo.git(&["config", "user.email", "fixture@localhost"])?;
    Ok(repo)
}

pub(super) fn init(root: &Path, case: Sample) -> Result<Repo> {
    let repo = empty_repo(root)?;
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
    landed: bool,
}

pub fn replay(runtime: Runtime) -> Result<Replay> {
    crate::verification::replay().context("runtime profiles")?;
    crate::pace::replay_capacity().context("capacity ledger")?;
    advisory::replay().context("advisory cache fixture")?;
    database::replay().context("database fixture")?;
    recovery::recovery()?;
    recovery::queue_replay().context("concurrent fixture")?;
    if runtime == Runtime::Bun {
        checks::existing_test_history().context("existing assertion history")?;
        checks::failing_suite().context("existing assertion fixture")?;
        checks::odd_tests().context("odd existing tests fixture")?;
        repairs::revision_replay().context("rewrite fixture")?;
        diagnostic::diagnostic_replay().context("diagnostic fixture")?;
        failures::replay().context("failing test names fixture")?;
        stored::replay().context("stored tests fixture")?;
        checks::flake_and_lru_replay().context("flake and lru fixture")?;
        resume::search_dynamic_proven_replay().context("search dynamic proven fixture")?;
        resume::interrupted_replay().context("interrupted bug fixture")?;
        rebase::replay().context("rebase fixture")?;
        hardening::hardening_replay().context("hardening fixture")?;
        seeds::simulator_seeds_replay().context("simulator seeds fixture")?;
        memory::ucb_memory_guards_replay().context("ucb memory guards fixture")?;
        redaction::replay().context("secret redaction fixture")?;
        hostile::replay().context("hostile repository fixture")?;
        bandit::bandit_and_rollover_replay().context("bandit and rollover fixture")?;
        bandit::mend_turns_and_patch_error_replay()
            .context("mend turns and patch error fixture")?;
        handoff::episodic_handoff_and_diff_replay().context("episodic handoff and diff fixture")?;
        pipeline::pipelining_and_recovery_replay().context("pipelining and recovery fixture")?;
        panel::efficiency_pool_and_panel_replay().context("efficiency pool and panel fixture")?;
        durability::north_star_durability_replay().context("north star durability fixture")?;
        standings::replay().context("standings from records fixture")?;
        early::early_replay().context("early step fixture")?;
        service::replay().context("service fixture")?;
        leads::replay().context("leads fixture")?;
        bench::replay().context("test bench fixture")?;
        kinds::replay().context("both kinds of hunt fixture")?;
        reported::replay().context("reported bug fixture")?;
        coverage::replay().context("neglected file fixture")?;
        first_run::own_code().context("own code fixture")?;
        handover::replay().context("handed over fixture")?;
    }
    if runtime != Runtime::Custom {
        hardening::retain_regression_replay(runtime).context("retain regression fixture")?;
    }
    let case = sample(runtime);

    check_runtime(runtime)?;
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    crate::pace::substitute_sandbox(&repo, case)?;
    let actions = first_run::propose_dirty(&repo, case)?;
    let github = crate::delivery::replay(&repo, 2)?;
    first_run::check_handoff(case)?;
    first_run::confirm_landing(&repo, case)?;
    Ok(Replay {
        github,
        runtime,
        actions,
        interrupted: true,
        stale_blocked: true,
        remote_refresh: remote::remote_scenario()?,
        learning: learning::learning_scenario()?,
        landed: true,
    })
}

fn check_runtime(runtime: Runtime) -> Result<()> {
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

    Ok(())
}

fn options() -> Options {
    Options {
        delivery: None,
        day: 1,
        rounds_per_day: 10,
        runtime: None,
        trial: None,
        stop: || false,
    }
}

fn land(repo: &Repo, run: Option<symbiote_engine::Record>) -> Result<symbiote_engine::Record> {
    let run = run.context("missing round")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert!(repo.state()?.waiting.contains(run.ticket.id));
    repo.land_latest()?.context("nothing landed")
}

fn fixture_repo(root: &Path) -> Result<Repo> {
    let repo = empty_repo(root)?;
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    Ok(repo)
}

fn response(answer: Value) -> Value {
    let tools = [("read", "read_page"), ("search", "search_code")];
    let tool = tools.iter().find(|(key, _)| answer.get(key).is_some());
    let answer = answer.to_string();
    let (finish, message) = match tool {
        None => ("stop", json!({"content": answer})),
        Some((_, name)) => {
            let call = json!({"name": name, "arguments": answer});
            let call = json!({"id": "call_s", "type": "function", "function": call});
            ("tool_calls", json!({"content": "", "tool_calls": [call]}))
        }
    };
    json!({"choices": [{"finish_reason": finish, "message": message}]})
}

fn metered_response(answer: Value, usage: Value) -> Value {
    let mut reply = response(answer);
    reply["usage"] = usage;
    reply
}
