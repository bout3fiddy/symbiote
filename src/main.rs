mod attach;
mod connect;
mod help;
mod replay;

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use symbiote_core::{Action, Outcome, Severity, line::Kind};
use symbiote_engine::{
    Access, Event, Plan, Repo, Runtime, SOURCE_BYTES_MAX, attached, bounded, connect,
    line::{Row, Told},
    storage_home,
};
use symbiote_providers::{catalog::MODELS, factory, github::Github};
use symbiote_service::{DAY_SECS, notify};
use symbiote_simulation::{Choice, PARTS_MAX, replay, simulate};

static STOP: AtomicBool = AtomicBool::new(false);
const RUNS_MAX: i64 = 1_000_000;
const APP_PORT: u16 = 7420;
const DEFAULT_RUNS: u32 = 1_000;
const INBOX_RECORDS: u64 = 256;
const REPORT_RECORDS: u64 = 50;
const RECORDS_MAX: u64 = 4096;
const HARM: fn(&str) -> serde_json::Result<Severity> = |harm| serde_json::from_value(json!(harm));
const KIND: fn(&str) -> serde_json::Result<Kind> = |kind| serde_json::from_value(json!(kind));

const _: () = {
    assert!(REPORT_RECORDS > 0);
    assert!(REPORT_RECORDS <= RECORDS_MAX);
    assert!(INBOX_RECORDS > 0);
    assert!(INBOX_RECORDS <= RECORDS_MAX);
    assert!(DEFAULT_RUNS > 0);
    assert!(DEFAULT_RUNS as i64 <= RUNS_MAX);
    assert!(RUNS_MAX <= u32::MAX as i64);
};

fn main() -> Result<()> {
    let Cli { cmd, json } = Cli::parse();
    match cmd {
        Cmd::Connect { provider } => connect::run(provider, json)?,
        Cmd::Login => factory::login()?,
        Cmd::Attach(args) => attach::run(args, json)?,
        Cmd::Notify(p) => notify(&storage_home()?, &p.repo()?)?,
        Cmd::Pause(p) => pause(&p.repo()?, true, json)?,
        Cmd::Resume(p) => pause(&p.repo()?, false, json)?,
        Cmd::Budget => report(factory::budget()?, json),
        Cmd::App { path, port } => app(path, port, json)?,
        Cmd::Status(p) => status(&p.path, json)?,
        Cmd::Verify(p) => report(p.repo()?.validate_project()?, json),
        Cmd::Coverage { project, runtime } => report(project.repo()?.coverage(runtime)?, json),
        Cmd::Prepare { project, runtime } => prepare(&project, runtime, json)?,
        Cmd::Inbox { project, last } => report(project.repo()?.inbox(last)?, json),
        Cmd::Report { project, last } => report(project.repo()?.report(last)?, json),
        Cmd::Inspect { run, evidence } => report(run.repo()?.inspect(run.id, evidence)?, json),
        Cmd::Feedback { at, id, decision } => {
            let value = serde_json::from_value(json!(decision))?;
            let trace = at.repo()?.feedback(id, value)?;
            report(json!({"id":id,"feedback":trace.feedback}), json)
        }
        Cmd::Policy { project, file } => {
            report(json!(project.repo()?.policy(file.as_deref())?), json)
        }
        Cmd::Learn { project, file } => report(project.repo()?.learn(&file)?, json),
        Cmd::Review { run, apply } => review(&run, apply, json)?,
        Cmd::Add { kind, row } => add(kind, row, json)?,
        Cmd::Bug(row) => add(Kind::Bug, row, json)?,
        Cmd::Rows(page) => {
            let rows = page.project.repo()?;
            let rows = rows.listed(page.kind, page.before, page.all)?;
            report(json!({"rows":rows}), json);
        }
        Cmd::Next(project) => {
            let fix = project.repo()?.next(symbiote_engine::now_ms()?)?;
            report(json!({"fix":fix,"how":help::HOW}), json);
        }
        Cmd::Done(answer) => done(&answer, json)?,
        Cmd::Mark(m) => {
            let security = m.security.map(|s| s == "yes");
            let (repo, action) = (m.project.repo()?, m.action.as_deref());
            report(repo.mark(&m.row, m.harm, security, action)?, json);
        }
        Cmd::Redo(run) => report(json!(run.repo()?.redo(run.id)?), json),
        Cmd::Refuse(refusal) => refuse(&refusal, json)?,
        Cmd::Land(run) => land(&run, json)?,
        Cmd::Simulate {
            seed,
            runs,
            scenes,
            restart: None,
        } => {
            simulation(seed, runs, scenes, json)?;
        }
        Cmd::Simulate {
            restart: Some(folder),
            ..
        } => symbiote_simulation::restart(&folder)?,
        Cmd::Advisories {
            project,
            runtime,
            check_reachability,
            force,
        } => advisories(project, runtime, (check_reachability, force), json)?,
        Cmd::Replay(args) => replay::run(args, json)?,
    }
    Ok(())
}

fn app(path: Option<PathBuf>, port: u16, json: bool) -> Result<()> {
    if let Some(url) = symbiote_app::open_at(port) {
        if json {
            println!("{}", json!({"url": url}));
        } else {
            println!("Symbiote is already open at {url}");
        }
        return Ok(());
    }
    let mut repos = attached()?;
    if path.is_some() || repos.is_empty() {
        let path = path.unwrap_or_else(|| PathBuf::from("."));
        let repo = Project { path }.repo()?;
        assert!(repo.state_dir.is_absolute());
        repos.retain(|each| each.state_dir != repo.state_dir);
        repos.insert(0, repo);
    }
    assert!(!repos.is_empty());
    ctrlc::set_handler(|| STOP.store(true, Ordering::Release))?;
    let budget = factory::budget;
    let options = symbiote_app::Options { port, budget };
    symbiote_app::run(repos, options, &STOP, |url| {
        if json {
            println!("{}", json!({"url": url}));
        } else {
            println!("Symbiote is at {url}, press Ctrl C to stop");
        }
    })
}

fn prepare(project: &Project, runtime: Option<Runtime>, json: bool) -> Result<()> {
    let connection = connect(&project.path, Access::Attach)?;
    let repo = &connection.repo;
    repo.idle()?;
    repo.refresh()?;
    preview(repo, runtime, json)?;
    Ok(())
}

impl Project {
    fn repo(&self) -> Result<Repo> {
        let repo = connect(&self.path, Access::Existing)?.repo;
        assert!(repo.root.is_absolute());
        assert!(repo.state_dir.is_absolute());
        assert_ne!(repo.root, repo.state_dir);
        Ok(repo)
    }
}

impl Run {
    fn repo(&self) -> Result<Repo> {
        assert!(self.id > 0);
        self.project.repo()
    }
}

fn pause(repo: &Repo, is_paused: bool, json: bool) -> Result<()> {
    let at_work = repo.pause(is_paused)?;
    assert!(at_work.iter().all(|run| *run > 0));
    let _ = notify(&storage_home()?, repo);
    report(json!({"paused":is_paused,"at_work":at_work}), json);
    Ok(())
}

fn add(kind: Kind, row: Added, json: bool) -> Result<()> {
    let repo = row.project.repo()?;
    let read = |path: &str| -> Result<String> {
        let bytes = bounded(Path::new(path), SOURCE_BYTES_MAX)?;
        Ok(String::from_utf8(bytes)?)
    };
    let test = row.test.map(|test| match kind {
        Kind::Fix => Ok(test),
        _ => read(&test),
    });
    let mut added = repo.tell(&Told {
        kind,
        words: row.words.trim().to_owned(),
        parent: row.parent,
        files: row.file,
        test: test.transpose()?,
        patch: row.patch.as_deref().map(read).transpose()?,
        overrules: row.overrules,
    })?;
    assert!(added["id"].is_u64());
    added["attached"] = json!(notify(&storage_home()?, &repo).is_ok());
    report(added, json);
    Ok(())
}

fn done(answer: &Answer, json: bool) -> Result<()> {
    assert!(answer.merged.is_none() || answer.declined.is_none());
    let repo = answer.run.repo()?;
    let merged = answer.merged.as_deref();
    let declined = answer.declined.as_deref();
    let record = repo.done(answer.run.id, answer.claim, merged, declined)?;
    assert_eq!(record.ticket.id, answer.run.id);
    assert_eq!(record.outcome == Outcome::Landed, merged.is_some());
    let _ = notify(&storage_home()?, &repo);
    report(json!(record), json);
    Ok(())
}

fn refuse(refusal: &Refusal, json: bool) -> Result<()> {
    let is_source_wrong = refusal.source_is_wrong;
    let why = (&*refusal.because, is_source_wrong);
    assert!(refusal.row > 0);
    let repo = refusal.at.repo()?;
    let row = repo.refuse(refusal.row, why, Github::open)?;
    assert_eq!(row.id, refusal.row);
    let next = is_source_wrong.then_some(help::CORRECT);
    let above = repo.above(row.id)?.into_iter().skip(1);
    let bug = above.into_iter().find(|row| row.body.kind() == Kind::Bug);
    report(json!({"row":row,"bug":bug,"next":next}), json);
    Ok(())
}

fn land(run: &Run, json: bool) -> Result<()> {
    assert!(run.id > 0);
    let repo = run.repo()?;
    let _lease = repo.lease(Duration::ZERO)?;
    repo.recover_workers()?;
    let record = repo.land_run(run.id)?;
    assert_eq!(record.ticket.id, run.id);
    report(json!(record), json);
    Ok(())
}

fn review(run: &Run, apply: bool, json: bool) -> Result<()> {
    assert!(run.id > 0);
    let connection = connect(&run.project.path, Access::Existing)?;
    let repo = &connection.repo;
    let response = if apply {
        let _lease = repo.lease(Duration::ZERO)?;
        repo.recover_workers()?;
        repo.accept(run.id, Github::open)?
    } else {
        repo.review(run.id)?
    };
    report(response, json);
    Ok(())
}

fn simulation(seed: u64, runs: u32, scenes: Scenes, json: bool) -> Result<()> {
    assert!(scenes.runtime.is_none() || scenes.fixture);
    let value = if scenes.fixture {
        let runtime = scenes.runtime;
        let runtime = runtime.unwrap_or(symbiote_simulation::DEFAULT_FIXTURE);
        let (part, only) = (scenes.part, scenes.only);
        assert!(part[0] <= part[1]);
        let choice = Choice {
            runtime,
            part,
            only,
        };
        let Some(played) = replay(&choice)? else {
            report(json!({"runtime":runtime,"part":part}), json);
            return Ok(());
        };
        let played = json!(played);
        assert_eq!(played["runtime"], json!(runtime));
        assert_eq!(played["interrupted"], true);
        assert_eq!(played["stale_blocked"], true);
        assert_eq!(played["landed"], true);
        played
    } else {
        let result = simulate(seed, runs)?;
        if scenes.e2e {
            symbiote_simulation::end_to_end()?;
        }
        assert_eq!(result.seed, seed);
        assert_eq!(result.runs, runs);
        assert_eq!(result.rejected.checked_add(result.verified), Some(runs));
        assert!(result.mutations_caught > 0);
        json!(result)
    };
    report(value, json);
    Ok(())
}

fn advisories(
    project: Project,
    runtime: Option<Runtime>,
    (check, force): (bool, bool),
    json: bool,
) -> Result<()> {
    let repo = project.repo()?;
    let ledger = factory::advisories(&repo, runtime, check, force, || {
        STOP.load(Ordering::Relaxed)
    })?;
    report(json!(ledger), json);
    Ok(())
}

#[derive(Parser)]
#[command(version,about=help::ABOUT)]
struct Cli {
    #[arg(long, global=true, help=help::JSON)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args)]
struct Scenes {
    #[arg(long, conflicts_with_all=["fixture","restart"],help="Run the offline end-to-end harness")]
    e2e: bool,
    #[arg(long,help=help::FIXTURE)]
    fixture: bool,
    #[arg(long,requires="fixture",help=help::FIXTURE_RUNTIME)]
    runtime: Option<Runtime>,
    #[arg(long,requires="fixture",value_parser=part,default_value="1/1",help=help::PART)]
    part: [usize; 2],
    #[arg(long,requires="fixture",default_value="",help=help::ONLY)]
    only: String,
}

fn part(text: &str) -> Result<[usize; 2]> {
    let (part, parts) = text.split_once('/').context("write it as 1/3")?;
    let (part, parts) = (part.parse()?, parts.parse()?);
    ensure!((1..=PARTS_MAX).contains(&parts), "1 to {PARTS_MAX} parts");
    ensure!((1..=parts).contains(&part), "no part {part} of {parts}");
    assert!(part <= parts);
    Ok([part, parts])
}

#[derive(Subcommand)]
enum Cmd {
    #[command(about = "Connect a provider using local credentials")]
    Connect {
        #[command(subcommand)]
        provider: connect::Provider,
    },
    #[command(about=factory::LOGIN_HELP)]
    Login,
    #[command(about=help::ATTACH)]
    Attach(Attach),
    #[command(about = "Notify the running controller after a push or check event")]
    Notify(Project),
    #[command(about=help::PAUSE)]
    Pause(Project),
    #[command(about = "Go on after a pause")]
    Resume(Project),
    #[command(about = factory::BUDGET_HELP)]
    Budget,
    #[command(about=help::APP)]
    App {
        #[arg(help=help::APP_PATH)]
        path: Option<PathBuf>,
        #[arg(long,default_value_t=APP_PORT,help=help::PORT)]
        port: u16,
    },
    #[command(about=help::STATUS)]
    Status(Project),
    #[command(about = "Run the local delivery verifier on the committed default branch")]
    Verify(Project),
    #[command(about=help::COVERAGE)]
    Coverage {
        #[command(flatten)]
        project: Project,
        #[arg(long,help=help::RUNTIME)]
        runtime: Option<Runtime>,
    },
    #[command(about=help::PREPARE)]
    Prepare {
        #[command(flatten)]
        project: Project,
        #[arg(long,help=help::RUNTIME)]
        runtime: Option<Runtime>,
    },
    #[command(about=help::INBOX)]
    Inbox {
        #[command(flatten)]
        project: Project,
        #[arg(
        long,
        default_value_t=INBOX_RECORDS,
        value_parser=clap::value_parser!(u64).range(1..=RECORDS_MAX),
        help=help::LAST
    )]
        last: u64,
    },
    #[command(about=help::REPORT)]
    Report {
        #[command(flatten)]
        project: Project,
        #[arg(
        long,
        default_value_t=REPORT_RECORDS,
        value_parser=clap::value_parser!(u64).range(1..=RECORDS_MAX),
        help=help::LAST
    )]
        last: u64,
    },
    #[command(about=help::INSPECT)]
    Inspect {
        #[command(flatten)]
        run: Run,
        #[arg(long,help=help::EVIDENCE)]
        evidence: bool,
    },
    #[command(about=help::FEEDBACK)]
    Feedback {
        #[arg(value_parser=clap::value_parser!(u64).range(1..),help=help::ID)]
        id: u64,
        #[arg(value_parser=["useful","regressed"])]
        decision: String,
        #[command(flatten)]
        at: Project,
    },
    #[command(about=help::POLICY)]
    Policy {
        #[command(flatten)]
        project: Project,
        #[arg(long,help=help::FILE)]
        file: Option<PathBuf>,
    },
    #[command(about=help::LEARN)]
    Learn {
        #[command(flatten)]
        project: Project,
        #[arg(long,help=help::FILE)]
        file: PathBuf,
    },
    #[command(about = "Check a verified repair locally or advance its GitHub delivery by one step")]
    Review {
        #[command(flatten)]
        run: Run,
        #[arg(long, help = "Publish or fast-forward under the local GitHub policy")]
        apply: bool,
    },
    #[command(about=help::ADD)]
    Add {
        #[arg(help=help::KIND,value_parser=KIND)]
        kind: Kind,
        #[command(flatten)]
        row: Added,
    },
    #[command(about=help::BUG)]
    Bug(Added),
    #[command(about=help::ROWS)]
    Rows(Page),
    #[command(about=help::NEXT)]
    Next(Project),
    #[command(about=help::DONE)]
    Done(Answer),
    #[command(about = "Change the harm, security mark or action of rules and books")]
    Mark(Mark),
    #[command(about=help::REDO)]
    Redo(Run),
    #[command(about=help::REFUSE)]
    Refuse(Refusal),
    #[command(about=help::LAND)]
    Land(Run),
    #[command(about=help::SIMULATE)]
    Simulate {
        #[arg(long,default_value_t=42,help=help::SEED)]
        seed: u64,
        #[arg(
        long,
        default_value_t=DEFAULT_RUNS,
        value_parser=clap::value_parser!(u32).range(1..=RUNS_MAX),
        help=help::RUNS
    )]
        runs: u32,
        #[command(flatten)]
        scenes: Scenes,
        #[arg(long,conflicts_with="fixture",help=help::RESTART)]
        restart: Option<PathBuf>,
    },
    #[command(about=factory::ADVISORIES_HELP)]
    Advisories {
        #[command(flatten)]
        project: Project,
        #[arg(long,help=help::RUNTIME)]
        runtime: Option<Runtime>,
        #[arg(long, help = "Check whether production code calls affected APIs")]
        check_reachability: bool,
        #[arg(long, help = factory::REFRESH_HELP)]
        force: bool,
    },
    #[command(about=help::REPLAY)]
    Replay(replay::Args),
}

#[derive(Args)]
struct Page {
    #[command(flatten)]
    project: Project,
    #[arg(long,help=help::KIND,value_parser=KIND)]
    kind: Option<Kind>,
    #[arg(long,help=help::ALL)]
    all: bool,
    #[arg(long,value_name="ID",help=help::BEFORE)]
    before: Option<u64>,
}

#[derive(Args)]
struct Project {
    #[arg(default_value=".",help=help::PATH)]
    path: PathBuf,
}

#[derive(Args)]
struct Added {
    #[arg(help=help::WORDS)]
    words: String,
    #[command(flatten)]
    project: Project,
    #[arg(long,value_name="ROW",help=help::PARENT,value_parser=clap::value_parser!(u64).range(1..))]
    parent: Option<u64>,
    #[arg(long,value_name="PATH",help=help::PLACE)]
    file: Vec<String>,
    #[arg(long,value_name="PATH",help=help::TEST)]
    test: Option<String>,
    #[arg(long,value_name="PATH",help=help::PATCH)]
    patch: Option<String>,
    #[arg(long,value_name="FILE:NAME",help=help::OVERRULES)]
    overrules: Vec<String>,
}

#[derive(Args)]
struct Mark {
    #[command(flatten)]
    project: Project,
    #[arg(long, required = true, value_name = "ID")]
    row: Vec<u64>,
    #[arg(long, value_parser=HARM, value_name="critical|high|medium|low")]
    harm: Option<Severity>,
    #[arg(long, value_parser=["yes","no"])]
    security: Option<String>,
    #[arg(long, value_name = "TEXT")]
    action: Option<String>,
}

#[derive(Args)]
struct Run {
    #[arg(help=help::ID,value_parser=clap::value_parser!(u64).range(1..))]
    id: u64,
    #[command(flatten)]
    project: Project,
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("answer").required(true).args(["merged","declined"])))]
struct Answer {
    #[command(flatten)]
    run: Run,
    #[arg(long,value_name="NUMBER",help=help::CLAIM)]
    claim: Option<u32>,
    #[arg(long,value_name="COMMIT",help=help::MERGED)]
    merged: Option<String>,
    #[arg(long,value_name="WHY",help=help::DECLINED)]
    declined: Option<String>,
}

#[derive(Args)]
struct Refusal {
    #[arg(help=help::ROW,value_parser=clap::value_parser!(u64).range(1..))]
    row: u64,
    #[command(flatten)]
    at: Project,
    #[arg(long,value_name="WHY",help=help::WRONG)]
    because: String,
    #[arg(long,help=help::SOURCE)]
    source_is_wrong: bool,
}

#[derive(Args)]
struct Attach {
    #[arg(long, help=help::RUNTIME)]
    runtime: Option<Runtime>,
    #[command(flatten)]
    project: Project,
    #[arg(long,help=help::DRY_RUN)]
    dry_run: bool,
    #[arg(long, conflicts_with_all = ["once", "dry_run"],
        help = "Let the running controller finish its steps and take over the project")]
    take_over: bool,
    #[arg(long,help=help::ONCE)]
    once: bool,
    #[arg(
        long,
        help=help::INTERVAL,
        default_value_t=0,
        value_parser=clap::value_parser!(u64).range(0..=DAY_SECS)
    )]
    interval: u64,
    #[arg(
        long,
        alias="rounds-per-day",
        help=help::HUNTS_PER_DAY,
        default_value_t=u32::MAX,
        hide_default_value=true,
        value_parser=clap::value_parser!(u32).range(1..)
    )]
    hunts_per_day: u32,
    #[arg(long, value_name="N", help=help::USD_PER_DAY, value_parser=daily_usd)]
    usd_per_day: Option<f64>,
    #[arg(
        long,
        conflicts_with = "auto_land",
        help = "Advance one verified GitHub repair per round under local policy"
    )]
    github: bool,
    #[arg(long,help=help::AUTO_LAND)]
    auto_land: bool,
}

fn daily_usd(text: &str) -> Result<f64> {
    let usd: f64 = text.parse()?;
    ensure!(
        usd.is_finite() && usd > 0.0,
        "expected a positive dollar amount"
    );
    Ok(usd)
}

fn report(value: Value, json: bool) {
    let mut out = std::io::stdout();
    let written = if json {
        writeln!(out, "{value}")
    } else {
        writeln!(out, "{value:#}")
    };
    if let Err(error) = written {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe, "{error}");
    }
}

fn describe(event: Event, json: bool) {
    match &event {
        Event::Reserved { id, path } => {
            assert!(*id > 0);
            assert!(!path.is_empty());
        }
        Event::Dispatch { id, .. } => assert!(*id > 0),
        Event::Finished { run } => {
            assert!(run.ticket.id > 0);
            if matches!(
                run.outcome,
                symbiote_core::Outcome::Ready | symbiote_core::Outcome::Landed
            ) {
                assert!(run.ticket.proposal.is_some());
            }
        }
    }
    if json {
        println!("{}", json!(event));
        return;
    }
    match event {
        Event::Reserved { id, path } => println!("#{id}  {path}"),
        Event::Dispatch { action, .. } => println!("  {action:?}"),
        Event::Finished { run } => {
            println!("  {:?}", run.outcome);
            if let Some(p) = run.ticket.proposal {
                println!("  {}\n  {}", p.branch, p.title);
            }
        }
    }
}

fn outline(plan: &Plan, kept: &[String], first: Option<&(Action, Row)>) {
    assert!(plan.targets > 0);
    assert!(!plan.target.is_empty());
    assert!(kept.iter().all(|path| !path.is_empty()));
    let steps = |commands: &[Vec<String>]| {
        let lines: Vec<_> = commands.iter().map(|words| words.join(" ")).collect();
        if lines.is_empty() {
            return "none".to_owned();
        }
        lines.join("\n            ")
    };
    println!("Files       {}", plan.targets);
    match first {
        Some((step, row)) => println!("First       {step:?}: {}", row.words),
        None => println!("First       nothing waits that could start now"),
    }
    if first.is_some_and(|(step, _)| !step.is_front()) {
        println!("In          {}", plan.target);
    }
    println!("Runtime     {}", plan.recipe.runtime.name());
    println!("Setup       {}", steps(&plan.recipe.setup));
    println!("Checks      {}", steps(&plan.recipe.checks));
    println!(
        "Sandbox     gets {:.2} MB of files",
        plan.bytes as f64 / 1e6
    );
    let rest = match kept.len() {
        0 => "nothing, no file is named like a secret".to_owned(),
        1 => format!("{}, named like a secret", kept[0]),
        n => format!("{} and {} more named like secrets", kept[0], n - 1),
    };
    println!("Stays here  {rest}");
    println!("Nothing was sent or changed. Add --json for every detail.");
}

fn preview(repo: &Repo, runtime: Option<Runtime>, json: bool) -> Result<()> {
    let inventory = repo.discover(runtime)?;
    let runtime = inventory.selection();
    let bytes = inventory.bytes;
    let kept = inventory.kept.clone();
    let base = inventory.base.clone();
    let (plan, first) = repo.first(inventory, MODELS)?;
    assert_eq!(plan.base, base);
    assert_eq!(plan.bytes, bytes);
    assert_eq!(plan.recipe.runtime, runtime);
    let snapshot = repo.snapshot(&plan)?;
    assert_eq!(snapshot.companions.len(), plan.companions.len());
    assert_eq!(
        snapshot.neighbor.is_some(),
        snapshot.neighbor_path.is_some()
    );
    assert!(snapshot.source.len() <= plan.bytes);
    if !json {
        outline(&plan, &kept, first.as_ref());
        return Ok(());
    }
    report(
        json!({
            "checkout":repo.root,"runtime":runtime,"base":plan.base,"target":plan.target,
            "first":first.map(|(step, row)| json!({"step":step,"words":row.words})),
            "sources":plan.targets,
            "snapshot_bytes":plan.bytes,"kept_here":kept,"neighbor":snapshot.neighbor.is_some(),
            "proposals_only":plan.proposals_only,"advice":plan.advice,
            "companions":snapshot.companions.iter().map(|c|&c.path).collect::<Vec<_>>(),
            "verification":plan.recipe,
            "guard_runs":plan.guards.iter().map(|g|g.0).collect::<Vec<_>>(),
            "provider_calls":0,
        }),
        json,
    );
    Ok(())
}

fn status(path: &Path, json: bool) -> Result<()> {
    let repo = connect(path, Access::Existing)?.repo;
    let today = repo.hunts_today()?;
    let controller = symbiote_service::status(&repo)?;
    let mut value = json!({
        "checkout":repo.root,"state_dir":repo.state_dir,"hunts_today":today,
        "running":repo.running()?,"paused":repo.is_paused()?,"jobs":repo.working()?,
        "unfinished":repo.unfinished()?,"bugs":repo.bug_counts()?,
        "approvals":repo.approvals()?, "controller":controller,
        "automatic":repo.automatic()?,"recent":repo.recent()?});
    if controller["usd_per_day"].is_number()
        && let Ok(used) = symbiote_providers::budget::spent_today(&storage_home()?, &repo.project())
    {
        assert!(used.is_finite());
        assert!(used >= 0.0);
        value["usd_today"] = json!(used);
    }
    report(value, json);
    Ok(())
}
