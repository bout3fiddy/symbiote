use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::ops::ControlFlow;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use symbiote_core::line::Kind;
use symbiote_core::schedule::Hunts;
use symbiote_core::{Action, Outcome, Reply, Step};
use symbiote_engine::line::{Body, Document, Draft, Row, SYMBIOTE, Told};
use symbiote_engine::{
    Bug, Controller, Event, Options, Plan, RUNNER, Record, Repo, Sheet, Snapshot, Workers, process,
};
use symbiote_providers::{Model, Request, Response, Sandbox, Team};
use tempfile::tempdir;

use crate::abreast::{abreast, parts};
use crate::copies::{self, ASIDE, FOLDERS};
use crate::samples::{Sample, edits, sample, whole};
use symbiote_engine::{Access, Held, Runtime, connect};
use symbiote_providers::machine::Machine;

mod advisory;
mod app;
mod away;
mod books;
mod broken_base;
mod changes;
mod checkpoint;
mod checks;
mod database;
mod desk;
mod diagnostic;
mod durability;
mod failures;
mod finds;
mod first_run;
mod ground;
mod handoff;
mod handover;
mod hardening;
mod hostile;
mod hunt;
mod idle;
mod intent;
mod invariants;
mod learning;
mod line;
mod memory;
mod model;
mod near;
mod objects;
mod overruled;
mod panel;
mod piles;
mod pipeline;
mod pipes;
mod prepared;
mod preview;
mod rebase;
mod recovery;
mod redaction;
mod refused;
mod remote;
mod repairs;
mod reported;
mod resume;
mod retries;
mod rollover;
mod script;
mod seeds;
mod service;
mod standings;
mod stored;
mod talk;
mod together;
mod told;
mod tools;
mod whole;
pub use talk::restart;

use script::{Checks, Disposable, script};

const STEPS_MAX: usize = 256;
const MOMENT: Duration = Duration::from_millis(300);

trait Case {
    fn round(&mut self, workers: &mut impl Workers) -> Result<Option<Record>>;
    fn continue_round<W: Workers>(
        &mut self,
        workers: &mut W,
        start: (usize, Held),
        before: impl FnMut(&W, usize, &Held) -> Result<()>,
    ) -> Result<Option<Record>>;
}

struct OneFind<'a, W>(&'a mut W);

impl<W: Workers> Workers for OneFind<'_, W> {
    fn models(&self) -> &'static [&'static str] {
        self.0.models()
    }
    fn need(&self) -> f64 {
        self.0.need()
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        if matches!(step, Step::Judge(_) | Step::Repair(_) | Step::Review(_)) {
            check_need(plan, self.0.need());
        }
        let reply = self.0.execute(step, plan, snapshot, sheet)?;
        if *step == Step::Hunt {
            sheet.over.push("hunt".into());
        }
        Ok(reply)
    }
}

fn check_need(plan: &Plan, need: f64) {
    let mut pressed = plan.standings.clone();
    pressed.pressed(need);
    assert_eq!(plan.standings, pressed, "ranked without what is left");
}

impl Case for Controller<'_> {
    fn round(&mut self, workers: &mut impl Workers) -> Result<Option<Record>> {
        self.continue_round(workers, (0, Held::new()), |_, _, _| Ok(()))
    }

    fn continue_round<W: Workers>(
        &mut self,
        workers: &mut W,
        (start, mut held): (usize, Held),
        mut before: impl FnMut(&W, usize, &Held) -> Result<()>,
    ) -> Result<Option<Record>> {
        let workers = &mut OneFind(workers);
        for nr in start..STEPS_MAX {
            before(workers.0, nr, &held)?;
            let Some(task) = self.pick(&mut held, workers.models())? else {
                return Ok(None);
            };
            let run = task.run;
            match self.work(task, workers)? {
                ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
                ControlFlow::Break(run) => {
                    held.remove(&run.ticket.id);
                    let row = run.ticket.row.filter(|_| run.outcome == Outcome::Written);
                    let row = row.map(|row| self.repo.above(row)).transpose()?;
                    if row.is_none_or(|rows| rows[0].body.kind() != Kind::Files) {
                        return Ok(Some(run));
                    }
                }
            }
        }
        bail!("no case ended in {STEPS_MAX} steps")
    }
}

const FIXTURE_BYTES_MAX: usize = 4 * 1024 * 1024;
pub const PARTS_MAX: usize = 16;
const LONG: [&str; 18] = [
    "service",
    "killed in conversation",
    "cut off at every save",
    "hardening",
    "shared check on a real server",
    "interrupted bug",
    "from files to a fix",
    "reported bug",
    "sealed update",
    "shared check",
    "shared check behind",
    "several finds",
    "fix alone",
    "re-check cut off",
    "gates",
    "overruled tests",
    "approved fixes",
    "queued fixes",
];

type Scene = (&'static str, fn() -> Result<()>);

const BASICS: [Scene; 6] = [
    ("runtime profiles", crate::verification::replay),
    ("capacity ledger", crate::pace::replay_capacity),
    ("advisory cache", advisory::replay),
    ("database", database::replay),
    ("recovery", recovery::recovery),
    ("concurrent work", recovery::queue_replay),
];

const SCENES: [Scene; 68] = [
    ("git objects", objects::replay),
    ("subprocess pipes", pipes::replay),
    ("broken base", broken_base::replay),
    ("removed program", pipes::replaced),
    ("candidate checks", crate::gateway::checks::replay),
    ("known holes", advisory::holes),
    ("resolved update", preview::replay),
    ("sealed update", preview::sealing),
    ("service", service::replay),
    ("project spending", service::project_spending),
    ("interrupted bug", resume::interrupted_replay),
    ("saved repair limits", resume::saved_limits),
    ("existing assertion history", checks::existing_test_history),
    ("existing assertion", checks::failing_suite),
    ("odd existing tests", checks::odd_tests),
    ("rewrite", repairs::revision_replay),
    ("diagnostic", diagnostic::diagnostic_replay),
    ("failing test names", failures::replay),
    ("stored tests", stored::replay),
    ("flake and lru", checks::flake_and_lru_replay),
    ("proven search", resume::search_dynamic_proven_replay),
    ("hardening", hardening::hardening_replay),
    ("full disk", hardening::full_disk),
    ("simulator seeds", seeds::simulator_seeds_replay),
    ("memory guards", memory::ucb_memory_guards_replay),
    ("secret redaction", redaction::replay),
    ("hostile repository", hostile::replay),
    ("rollover", rollover::replay),
    ("mend turns", rollover::mend_turns_and_patch_error_replay),
    ("handoff", handoff::episodic_handoff_and_diff_replay),
    ("piles", piles::replay),
    ("pipelining", pipeline::pipelining_and_recovery_replay),
    ("neighbours", near::neighbours),
    ("panel", panel::efficiency_pool_and_panel_replay),
    ("durability", durability::north_star_durability_replay),
    ("standings", standings::replay),
    ("command line", desk::replay),
    ("killed in conversation", talk::replay),
    ("line of rows", line::replay),
    ("mark rules and books", line::marks),
    ("critical searches take turns", line::critical),
    ("severity and cost", line::severity),
    ("judge severity", line::judged),
    ("mended severity", hunt::untyped_test),
    ("map of invariants", invariants::replay),
    ("from document to files", intent::replay),
    ("rules searched together", together::replay),
    ("from files to a fix", hunt::replay),
    ("refused rows", refused::replay),
    ("legacy critical rest", refused::legacy),
    ("overruled tests", overruled::replay),
    ("several finds", finds::replay),
    ("rules of the whole application", whole::replay),
    ("rules in books", books::replay),
    ("missing rules by action", books::actions),
    ("changed files", changes::replay),
    ("reported bug", reported::replay),
    ("rows by hand", told::replay),
    ("own code", first_run::own_code),
    ("idle command", idle::replay),
    ("handed over", handover::replay),
    ("prepared copies", prepared::replay),
    ("copies on another machine", away::replay),
    ("unread past", ground::unread_past),
    ("file freed between", ground::freed_between),
    ("commit between", ground::moved_between),
    ("policy between", ground::allowed_between),
    ("document gone between", ground::gone_between),
];

pub(super) fn fixture_bytes(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    symbiote_engine::bounded(path.as_ref(), FIXTURE_BYTES_MAX)
}

fn fixture_text(path: impl AsRef<Path>) -> Result<String> {
    Ok(String::from_utf8(fixture_bytes(path)?)?)
}

pub(super) fn keep(repo: &Repo, run: &Value) -> Result<()> {
    assert!(run["run"]["id"].is_u64());
    let sql = "INSERT INTO trace (record, proof)
        VALUES (json_remove(?1, '$.evidence'), ?1 -> '$.evidence')";
    let saved = repo.write(sql, [run.to_string()])?;
    assert!(saved <= 1);
    Ok(())
}

fn wake(repo: &Repo) -> Result<()> {
    reschedule(repo, 0)
}

fn reschedule(repo: &Repo, after_ms: u64) -> Result<()> {
    let rows = "UPDATE line SET after_ms = ?1 WHERE state = 'waiting' AND run IS NOT NULL";
    let next = repo.write("UPDATE next SET after_ms = ?1", [after_ms])?;
    let waiting = repo.write(rows, [after_ms])?;
    assert!(next + waiting <= 8, "rescheduled {next} and {waiting}");
    Ok(())
}

fn report(repo: &Repo, words: &str, file: Option<&str>, test: Option<String>) -> Result<Value> {
    repo.tell(&Told {
        kind: Kind::Bug,
        words: words.to_owned(),
        parent: None,
        files: file.map(str::to_owned).into_iter().collect(),
        test,
        patch: None,
        overrules: vec![],
    })
}

fn refuse(repo: &Repo, row: u64, why: &str, is_source_wrong: bool) -> Result<Row> {
    let nowhere = || -> Result<symbiote_providers::github::Github> { bail!("nothing is open") };
    repo.refuse(row, (why, is_source_wrong), nowhere)
}

fn reports(repo: &Repo, before: Option<u64>) -> Result<Vec<Value>> {
    repo.listed(Some(Kind::Bug), before, false)
}

fn open_bugs(repo: &Repo, is_tried: bool) -> Result<Vec<Row>> {
    let sql = "SELECT record FROM line
        WHERE kind = 'bug' AND state = 'waiting' AND (tries > 0) = ?1 ORDER BY id";
    repo.read(sql, [is_tried])
}

fn fixes(repo: &Repo, is_merged: bool) -> Result<Vec<u64>> {
    let mut open = repo.deliveries()?;
    open.retain(|fix| fix.merged_nr().is_some() == is_merged);
    assert!(open.iter().all(|fix| fix.run.is_some()));
    Ok(open.iter().filter_map(|fix| fix.run).collect())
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

fn set_aside(repo: &Repo) -> Result<()> {
    let documents = repo.discover(None)?.documents();
    assert!(!documents.is_empty());
    for (path, oid) in documents {
        repo.add_row(&Draft {
            parent: None,
            words: path.clone(),
            body: Body::Project(Document {
                path,
                oid,
                part: 0,
                action: None,
                seen: None,
            }),
            added_by: SYMBIOTE.into(),
            run: None,
        })?;
    }
    let sql = "UPDATE line SET state = 'done', outcome = 'no_finding' WHERE kind = 'project'";
    repo.write(sql, []).map(drop)
}

fn learn(repo: &Repo) -> Result<()> {
    let mut controller = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    };
    assert!(controller.round(&mut Cut)?.is_none(), "a round too many");
    Ok(())
}

fn a_day_later(repo: &Repo) -> Result<()> {
    let sql = "UPDATE run SET record =
        json_set(record, '$.started_ms', record ->> '$.started_ms' - ?1)";
    assert!(repo.write(sql, [symbiote_core::pace::DAY_MS])? > 0);
    assert_eq!(repo.hunts_today()?, 0, "yesterday counts");
    Ok(())
}

fn look_again(repo: &Repo) -> Result<()> {
    let sql = "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0
        WHERE id = (SELECT max(id) FROM line WHERE kind = 'files')";
    assert_eq!(repo.write(sql, [])?, 1);
    Ok(())
}

struct Cut;
impl Workers for Cut {
    fn execute(&mut self, _: &Step, _: &Plan, _: &Snapshot, _: &mut Sheet) -> Result<Reply> {
        bail!("interrupted")
    }
}

fn empty_repo(root: &Path) -> Result<Repo> {
    process::run(
        process::tool("git", |git| {
            git.current_dir(root)
                .args(["init", "-q", "--template=", "-b", "main"])
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
        }),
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
    init_named(root, case, "fixture")
}

fn init_named(root: &Path, case: Sample, message: &str) -> Result<Repo> {
    let repo = empty_repo(root)?;
    fs::create_dir_all(root.join(case.path).parent().context("source")?)?;
    fs::write(root.join(case.manifest), case.metadata)?;
    fs::write(root.join(case.path), case.source)?;
    repo.git(&["add", "-f", "--", case.path, case.manifest])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", message])?;
    Ok(repo)
}

#[derive(Serialize, Debug)]
pub struct Replay {
    runtime: Runtime,
    actions: Vec<Action>,
    interrupted: bool,
    stale_blocked: bool,
    remote_refresh: Option<bool>,
    learning: Option<Value>,
    github: Value,
    landed: bool,
}

#[derive(Clone, Debug)]
pub struct Choice {
    pub runtime: Runtime,
    pub part: [usize; 2],
    pub only: String,
}

impl Choice {
    fn scenes(&self) -> Vec<Scene> {
        let [part, parts] = self.part;
        assert!((1..=PARTS_MAX).contains(&parts));
        assert!((1..=parts).contains(&part));
        let is_whole = self.runtime == Runtime::Bun;
        let further = [&rebase::SCENES[..], &SCENES].concat();
        let further = further.into_iter().filter(|_| is_whole);
        let mut scenes: Vec<Scene> = BASICS.into_iter().chain(further).collect();
        let place = |name: &str| LONG.iter().position(|long| *long == name);
        scenes.sort_by_key(|(name, _)| place(name).unwrap_or(LONG.len()));
        let own = scenes.into_iter().skip(part - 1).step_by(parts);
        let mut selected: Vec<_> = own.filter(|(name, _)| name.contains(&self.only)).collect();
        selected.sort_by_key(|(name, _)| !matches!(*name, "idle command" | "broken base"));
        selected
    }
}

fn side_by_side(scenes: &[Scene]) -> Result<()> {
    let play = |(name, scene): &Scene| {
        let began = Instant::now();
        let ended = std::panic::catch_unwind(scene);
        let ended = ended.unwrap_or_else(|_| Err(anyhow!("panicked")));
        let word = ["failed", "passed"][usize::from(ended.is_ok())];
        eprintln!("{name}: {word} in {:.3} s", began.elapsed().as_secs_f64());
        ended.context(*name)
    };
    let groups = scenes.partition_point(|(name, _)| {
        matches!(*name, "idle command" | "broken base") || LONG.contains(name)
    });
    crate::abreast::grouped(scenes, play, groups).map(drop)
}

pub fn replay(choice: &Choice) -> Result<Option<Replay>> {
    copies::PROPOSALS.clear()?;
    let scenes = choice.scenes();
    let complete = choice.only.is_empty();
    let is_own = choice.part[0] == 1 && "runtime round".contains(&choice.only);
    assert!(!is_own || !complete || scenes.len() >= BASICS.len() / choice.part[1]);
    ensure!(is_own || !scenes.is_empty(), "no such scene");
    let (whole, played) = std::thread::scope(|scope| {
        let round = scope.spawn(|| {
            is_own
                .then(|| whole_round(choice.runtime, complete))
                .transpose()
        });
        let played = scope.spawn(|| {
            if scenes.is_empty() {
                Ok(())
            } else {
                side_by_side(&scenes)
            }
        });
        (round.join(), played.join().expect("scenes catch"))
    });
    let is_base = |name: &String| name.starts_with("base-");
    let is_used = FOLDERS.names().is_ok_and(|names| names.iter().any(is_base));
    let whole = whole.unwrap_or_else(|_| Err(anyhow!("panicked")));
    let (mut found, mut failed) = (None, vec![]);
    match whole.context("whole round") {
        Ok(whole) => found = whole,
        Err(why) => failed.push(format!("{why:#}")),
    }
    let ended = [
        played,
        FOLDERS.clear(),
        ASIDE.clear(),
        copies::PROPOSALS.clear(),
    ];
    failed.extend(
        ended
            .into_iter()
            .filter_map(|end| Some(format!("{:#}", end.err()?))),
    );
    ensure!(failed.is_empty(), "{}", failed.join("\n"));
    assert_eq!(found.is_some(), is_own);
    assert!(!is_own || is_used);
    Ok(found)
}

fn whole_round(runtime: Runtime, complete: bool) -> Result<Replay> {
    hardening::kept_elsewhere(runtime).context("kept test fixture")?;
    let case = sample(runtime);

    check_runtime(runtime)?;
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    crate::pace::substitute_sandbox(&repo, case)?;
    let actions = first_run::propose_dirty(&repo, case)?;
    let github = crate::delivery::replay(&repo, repo.last_run()?)?;
    first_run::check_handoff(case)?;
    first_run::confirm_landing(&repo, case)?;
    Ok(Replay {
        github,
        runtime,
        actions,
        interrupted: true,
        stale_blocked: true,
        remote_refresh: complete.then(remote::remote_scenario).transpose()?,
        learning: complete.then(learning::learning_scenario).transpose()?,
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

fn options() -> Options<'static> {
    hunting(99)
}

fn hunting(hunts_per_day: u32) -> Options<'static> {
    Options {
        flow: None,
        can_ask: true,
        checks: None,
        urgent_only: false,
        only_requested: false,
        turn: None,
        grants: &[],
        spent: &|_| Ok(0),
        hunts: Hunts::Follow,
        hunts_per_day,
        runtime: None,
        stop: &|| false,
    }
}

fn land(repo: &Repo, run: Option<symbiote_engine::Record>) -> Result<symbiote_engine::Record> {
    let run = run.context("missing round")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert_eq!(repo.approvals()?[0].run, Some(run.ticket.id));
    repo.land_latest()?.context("nothing landed")
}

fn fixture_repo(root: &Path) -> Result<Repo> {
    let repo = empty_repo(root)?;
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    Ok(repo)
}

fn response(answer: Value) -> Value {
    copies::hand_in(&answer);
    if answer.get("command").is_some() {
        return tool_calls(&[("run", answer)]);
    }
    let message = json!({"content": answer.to_string()});
    json!({"choices": [{"finish_reason": "stop", "message": message}]})
}

fn tool_calls(asked: &[(&str, Value)]) -> Value {
    let calls = asked.iter().enumerate().map(|(at, (name, arguments))| {
        let function = json!({"name": name, "arguments": arguments.to_string()});
        json!({"id": format!("call_{at}"), "type": "function", "function": function})
    });
    let calls: Vec<_> = calls.collect();
    assert!(!calls.is_empty());
    let message = json!({"content": "", "tool_calls": calls});
    json!({"choices": [{"finish_reason": "tool_calls", "message": message}]})
}

fn thinking(mut reply: Value, thought: &str) -> Value {
    let message = &mut reply["choices"][0]["message"];
    assert!(message["tool_calls"].is_array());
    message["reasoning_content"] = thought.into();
    reply
}

fn metered_response(answer: Value, usage: Value) -> Value {
    let mut reply = response(answer);
    reply["usage"] = usage;
    reply
}
