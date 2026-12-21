mod help;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use symbiote_engine::{Access, Controller, Event, Options, Repo, Runtime, connect};
use symbiote_providers::{Boat, Boundless, Team, check_key};
use symbiote_simulation::{replay, simulate};

static STOP: AtomicBool = AtomicBool::new(false);
const DAY_SECS: u64 = 86_400;

#[derive(Parser)]
#[command(version,about=help::ABOUT)]
struct Cli {
    #[arg(long, global=true, help=help::JSON)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(about=help::LOGIN)]
    Login,
    #[command(about=help::ATTACH)]
    Attach(Attach),
    #[command(about=help::STATUS)]
    Status(Project),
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
        #[arg(long,default_value_t=256,value_parser=clap::value_parser!(u64).range(1..=4096),help=help::LAST)]
        last: u64,
    },
    #[command(about=help::REPORT)]
    Report {
        #[command(flatten)]
        project: Project,
        #[arg(long,default_value_t=50,value_parser=clap::value_parser!(u64).range(1..=4096),help=help::LAST)]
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
        #[arg(value_parser=["useful","false-positive","regressed"])]
        decision: String,
        #[command(flatten)]
        project: Project,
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
    #[command(about=help::LAND)]
    Land(Run),
    #[command(about=help::ACKNOWLEDGE)]
    Acknowledge(Run),
    #[command(about=help::SIMULATE)]
    Simulate {
        #[arg(long,default_value_t=42,help=help::SEED)]
        seed: u64,
        #[arg(long,default_value_t=1000,value_parser=clap::value_parser!(u32).range(1..=1_000_000),help=help::RUNS)]
        runs: u32,
        #[arg(long,help=help::FIXTURE)]
        fixture: bool,
        #[arg(long,requires="fixture",help=help::FIXTURE_RUNTIME)]
        runtime: Option<Runtime>,
    },
}

#[derive(Args)]
struct Project {
    #[arg(default_value=".",help=help::PATH)]
    path: PathBuf,
}

#[derive(Args)]
struct Run {
    #[arg(help=help::ID,value_parser=clap::value_parser!(u64).range(1..))]
    id: u64,
    #[command(flatten)]
    project: Project,
}

#[derive(Args)]
struct Attach {
    #[arg(long, help=help::RUNTIME)]
    runtime: Option<Runtime>,
    #[command(flatten)]
    project: Project,
    #[arg(long,help=help::DRY_RUN)]
    dry_run: bool,
    #[arg(long,help=help::ONCE)]
    once: bool,
    #[arg(long,help=help::INTERVAL,default_value_t=900,value_parser=clap::value_parser!(u64).range(60..=86400))]
    interval: u64,
    #[arg(long,help=help::ROUNDS_PER_DAY,default_value_t=6,value_parser=clap::value_parser!(u32).range(1..=48))]
    rounds_per_day: u32,
    #[arg(long,help=help::AUTO_LAND)]
    auto_land: bool,
    #[arg(long,help=help::AGENT)]
    agent: Option<PathBuf>,
}

fn day() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / DAY_SECS)
}

fn report(value: Value, json: bool) {
    if json {
        println!("{value}");
    } else {
        println!("{value:#}");
    }
}

fn describe(event: Event, json: bool) {
    if json {
        report(json!(event), true);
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
        Event::Budget { rounds, .. } => println!("UTC daily limit reached ({rounds} rounds)"),
    }
}

fn preview(repo: &Repo, runtime: Option<Runtime>, json: bool) -> Result<()> {
    let state = repo.state()?;
    let inventory = repo.discover(runtime)?;
    let Some(runtime) = inventory.selection(&state) else {
        report(
            json!({"base":inventory.base,"choices":inventory.choices,"needs_selection":true,"provider_calls":0}),
            json,
        );
        return Ok(());
    };
    let plan = repo.plan(inventory, runtime, &state.revision, state.cursor)?;
    let snapshot = repo.snapshot(&plan)?;
    report(
        json!({
            "checkout":repo.root,"runtime":runtime,"base":plan.base,"target":plan.target,"sources":plan.targets,
            "snapshot_bytes":plan.bytes,"neighbor":snapshot.neighbor.is_some(),
            "proposals_only":plan.proposals_only,"advice":plan.advice,"companions":snapshot.companions.iter().map(|c|&c.path).collect::<Vec<_>>(),
            "verification":plan.recipe,"guard_runs":plan.guards.iter().map(|g|g.0).collect::<Vec<_>>(),"baseline_cached":state.baseline==plan.key() && plan.guards.is_empty(),
            "provider_calls":0,"interrupted":state.active,
        }),
        json,
    );
    Ok(())
}

fn boat_login() -> Result<()> {
    check_key()?;
    let status = Command::new("boat")
        .arg("login")
        .env_remove("BOUNDLESS_API_KEY")
        .status()
        .context("install the Boat CLI")?;
    ensure!(status.success(), "Boat login failed");
    Ok(())
}

fn attach(args: Attach, json: bool) -> Result<()> {
    let connection = connect(
        &args.project.path,
        if args.dry_run {
            Access::Preview
        } else {
            Access::Attach
        },
    )?;
    let repo = &connection.repo;
    if args.dry_run {
        return preview(repo, args.runtime, json);
    }
    let agent = args
        .agent
        .map(|p| p.canonicalize())
        .transpose()
        .context("cannot find agent")?;
    if let Some(path) = &agent {
        ensure!(path.is_file(), "expected an agent executable");
    }
    let mut team = Team {
        model: Boundless::from_env()?,
        sandbox: Boat,
    };
    symbiote_engine::process::run(Command::new("boat").arg("--version"), vec![], 4096, 10)
        .context("install the Boat CLI and run symbiote login")?;
    ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed))?;
    let mut emit = |event| describe(event, json);
    while !STOP.load(Ordering::Relaxed) {
        let options = Options {
            auto_land: args.auto_land,
            runtime: args.runtime,
            stop: || STOP.load(Ordering::Relaxed),
            agent: agent.as_deref(),
            rounds_per_day: args.rounds_per_day,
            day: day()?,
        };
        let result = Controller {
            repo,
            options,
            emit: &mut emit,
        }
        .round(&mut team)?;
        if let Some(record) = result
            && record.outcome == symbiote_core::Outcome::BaselineFailed
        {
            bail!("baseline failed, check the project commands on the committed revision");
        }
        if args.once {
            break;
        }
        for _ in 0..args.interval {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    Ok(())
}

fn status(path: &Path, json: bool) -> Result<()> {
    let repo = connect(path, Access::Existing)?.repo;
    let state = repo.state()?;
    let today = if state.budget.day == day()? {
        state.budget.rounds
    } else {
        0
    };
    report(
        json!({"checkout":repo.root,"state_dir":repo.state_dir,"rounds_today":today,"active":state.active,"recent":state.recent}),
        json,
    );
    Ok(())
}

fn main() -> Result<()> {
    let Cli { cmd, json } = Cli::parse();
    match cmd {
        Cmd::Login => boat_login()?,
        Cmd::Attach(args) => attach(args, json)?,
        Cmd::Status(p) => status(&p.path, json)?,
        Cmd::Coverage { project, runtime } => report(
            connect(&project.path, Access::Existing)?
                .repo
                .coverage(runtime)?,
            json,
        ),
        Cmd::Prepare { project, runtime } => {
            let connection = connect(&project.path, Access::Attach)?;
            let repo = &connection.repo;
            let _guard = repo.lock()?;
            repo.state()?.idle()?;
            repo.refresh()?;
            preview(repo, runtime, json)?;
        }
        Cmd::Inbox { project, last } => report(
            connect(&project.path, Access::Existing)?.repo.inbox(last)?,
            json,
        ),
        Cmd::Report { project, last } => report(
            connect(&project.path, Access::Existing)?
                .repo
                .report(last)?,
            json,
        ),
        Cmd::Inspect { run, evidence } => report(
            connect(&run.project.path, Access::Existing)?
                .repo
                .inspect(run.id, evidence)?,
            json,
        ),
        Cmd::Feedback {
            project,
            id,
            decision,
        } => {
            let value = serde_json::from_value(json!(decision))?;
            let trace = connect(&project.path, Access::Existing)?
                .repo
                .feedback(id, value)?;
            report(json!({"id":id,"feedback":trace.feedback}), json)
        }
        Cmd::Policy { project, file } => report(
            json!(
                connect(&project.path, Access::Existing)?
                    .repo
                    .policy(file.as_deref())?
            ),
            json,
        ),
        Cmd::Learn { project, file } => report(
            connect(&project.path, Access::Existing)?
                .repo
                .learn(&file)?,
            json,
        ),
        Cmd::Land(run) => report(
            json!(
                connect(&run.project.path, Access::Existing)?
                    .repo
                    .land_run(run.id)?
            ),
            json,
        ),
        Cmd::Acknowledge(run) => report(
            json!(
                connect(&run.project.path, Access::Existing)?
                    .repo
                    .acknowledge(run.id)?
            ),
            json,
        ),
        Cmd::Simulate {
            seed,
            runs,
            fixture,
            runtime,
        } => {
            let mut value = json!(simulate(seed, runs)?);
            if fixture {
                value["fixture"] = json!(replay(runtime.unwrap_or(Runtime::Python))?);
            }
            report(value, json);
        }
    }
    Ok(())
}
