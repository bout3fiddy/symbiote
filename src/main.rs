mod connect;
mod help;
mod service;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use symbiote_engine::{Access, Controller, Event, Options, Repo, Runtime, connect};
use symbiote_providers::{Boat, Boundless, Team, budget, check_key, github::Github};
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
    #[command(about = "Connect a provider using local credentials")]
    Connect {
        #[command(subcommand)]
        provider: connect::Provider,
    },
    #[command(about=help::LOGIN)]
    Login,
    #[command(about=help::ATTACH)]
    Attach(Attach),
    #[command(about = "Notify the running controller after a push or check event")]
    Notify(Project),
    #[command(about = "Show estimated model allowance and included Boat capacity")]
    Budget,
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
    #[command(about = "Check a verified repair locally or advance its GitHub delivery by one step")]
    Review {
        #[command(flatten)]
        run: Run,
        #[arg(
            long,
            conflicts_with = "withdraw",
            help = "Publish or fast-forward under the local GitHub policy"
        )]
        apply: bool,
        #[arg(
            long,
            help = "Abandon a pending candidate before merging, keeping its branch"
        )]
        withdraw: bool,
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
    #[command(about=help::ADVISORIES)]
    Advisories {
        #[command(flatten)]
        project: Project,
        #[arg(long,help=help::RUNTIME)]
        runtime: Option<Runtime>,
        #[arg(long, help = "Check whether production code calls affected APIs")]
        check_reachability: bool,
        #[arg(long, help = "Bypass lockfile hash cache and re-query OSV")]
        force: bool,
    },
    #[command(about=help::REPLAY)]
    Replay {
        #[command(flatten)]
        project: Project,
        #[arg(long, help = "Commit SHA or ref to inspect read-only")]
        commit: String,
        #[arg(long, help = "Target source path to audit")]
        target: String,
        #[arg(long, default_value = "guards", value_parser = ["guards", "break"])]
        lens: String,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long,help=help::RUNTIME)]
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
    #[arg(long,help=help::INTERVAL,default_value_t=0,value_parser=clap::value_parser!(u64).range(0..=86400))]
    interval: u64,
    #[arg(long,help=help::ROUNDS_PER_DAY,default_value_t=u32::MAX,value_parser=clap::value_parser!(u32).range(1..))]
    rounds_per_day: u32,
    #[arg(long, conflicts_with_all=["auto_land","agent"],help="Advance one verified GitHub repair per round under local policy")]
    github: bool,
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
    let delivery = args.github || repo.automatic()?;
    ensure!(
        !delivery || !(args.auto_land || args.agent.is_some()),
        "configured GitHub delivery conflicts with local landing or an external agent"
    );
    let _lease = repo.lease()?;
    if repo.automatic()? {
        return service::run(repo, &args, json);
    }
    let agent = args
        .agent
        .map(|p| p.canonicalize())
        .transpose()
        .context("cannot find agent")?;
    if let Some(path) = &agent {
        ensure!(path.is_file(), "expected an agent executable");
    }
    ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed))?;
    let mut emit = |event| describe(event, json);
    let mut access = symbiote_providers::github::Access::default();
    while !STOP.load(Ordering::Relaxed) {
        let state = repo.state()?;
        if delivery && let Some(delivery) = state.delivery {
            let result = repo.accept(delivery.id, || access.open())?;
            let failed = result["delivery"]["gate"] == "failed" && result["outcome"] == "landed";
            report(result, json);
            ensure!(
                !failed,
                "checks failed after merging, inspect the repair before continuing"
            );
        } else {
            state.idle()?;
            let today = day()?;
            if state.budget.day == today && state.budget.rounds >= args.rounds_per_day {
                emit(Event::Budget {
                    day: today,
                    rounds: state.budget.rounds,
                });
                if args.once {
                    break;
                }
                wait(DAY_SECS - SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() % DAY_SECS);
                continue;
            }
            let pace = budget::Pace::acquire()?;
            let delay = pace.wait_ms;
            if delay > 0 {
                drop(pace);
                report(json!({"event":"provider_budget","wait_ms":delay}), json);
                if args.once {
                    break;
                }
                wait(delay.div_ceil(1000));
                continue;
            }
            let preflight = delivery
                .then(|| repo.github_ready(|| access.open()))
                .transpose();
            if !args.once
                && let Err(error) = &preflight
                && let Some(hold) = error.downcast_ref::<symbiote_engine::acceptance::GateHold>()
            {
                drop(pace);
                report(
                    json!({"event":"waiting_for_checks","gate":hold.0,"wait_secs":args.interval}),
                    json,
                );
                wait(args.interval);
                continue;
            }
            let github = preflight?;
            let mut team = Team {
                model: Boundless::from_env(&pace, || STOP.load(Ordering::Relaxed))?,
                sandbox: Boat,
            };
            let options = Options {
                github,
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
            pace.finish()?;
            drop(pace);
            if let Some(record) = &result
                && record.outcome == symbiote_core::Outcome::BaselineFailed
            {
                bail!("baseline failed, check the project commands on the committed revision");
            }
            if delivery
                && !STOP.load(Ordering::Relaxed)
                && let Some(record) = result
                && record.outcome == symbiote_core::Outcome::Ready
            {
                report(repo.accept(record.ticket.id, || access.open())?, json);
            }
        }
        if args.once {
            break;
        }
        wait(args.interval);
    }
    Ok(())
}

fn wait(seconds: u64) {
    for _ in 0..seconds {
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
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
        json!({"checkout":repo.root,"state_dir":repo.state_dir,"rounds_today":today,"active":state.active,"running":repo.running()?,"jobs":state.jobs,"queue":state.queue,"changes":state.changes,"proven":state.proven,"delivery_paused":state.suspended,"controller":service::status(&repo),
            "automatic":repo.automatic()?,"delivery":state.delivery,"recent":state.recent}),
        json,
    );
    Ok(())
}

fn main() -> Result<()> {
    let Cli { cmd, json } = Cli::parse();
    match cmd {
        Cmd::Connect { provider } => connect::run(provider, json)?,
        Cmd::Login => boat_login()?,
        Cmd::Attach(args) => attach(args, json)?,
        Cmd::Notify(p) => service::notify(&connect(&p.path, Access::Existing)?.repo)?,
        Cmd::Budget => report(budget::status()?, json),
        Cmd::Status(p) => status(&p.path, json)?,
        Cmd::Verify(p) => report(
            connect(&p.path, Access::Existing)?
                .repo
                .validate_project()?,
            json,
        ),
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
        Cmd::Review {
            run,
            apply,
            withdraw,
        } => {
            let connection = connect(&run.project.path, Access::Existing)?;
            let repo = &connection.repo;
            let response = if withdraw {
                repo.withdraw(run.id)?
            } else if apply {
                repo.accept(run.id, Github::open)?
            } else {
                repo.review(run.id)?
            };
            report(response, json);
        }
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
        Cmd::Advisories {
            project,
            runtime,
            check_reachability,
            force,
        } => {
            let repo = connect(&project.path, Access::Existing)?.repo;
            let ledger = if check_reachability {
                let pace = budget::Pace::acquire()?;
                let mut client = Boundless::for_follow_up(&pace, || STOP.load(Ordering::Relaxed))?;
                let mut caller = |req: Value| {
                    use symbiote_providers::Model;
                    client.complete_follow_up(req)
                };
                let res = symbiote_providers::advisory::scan_repo(
                    &repo,
                    Some(&mut caller),
                    runtime,
                    force,
                )?;
                pace.finish()?;
                res
            } else {
                symbiote_providers::advisory::scan_repo(&repo, None, runtime, force)?
            };
            report(json!(ledger), json);
        }
        Cmd::Replay {
            project,
            commit,
            target,
            lens,
            model,
            runtime,
        } => {
            use symbiote_engine::Workers;
            let repo = connect(&project.path, Access::Preview)?.repo;
            let chosen_lens = if lens == "break" {
                symbiote_core::Lens::Break
            } else {
                symbiote_core::Lens::Guards
            };
            let plan = repo.plan_at(&commit, &target, chosen_lens, &model, runtime)?;
            let snapshot = repo.snapshot(&plan)?;
            let pace = budget::Pace::acquire()?;
            let mut team = Team {
                model: Boundless::for_follow_up(&pace, || STOP.load(Ordering::Relaxed))?,
                sandbox: Boat,
            };
            let started = symbiote_engine::now_ms()?;
            let mut hunt_meter = symbiote_engine::Meter::default();
            let hunt = team.execute(
                &symbiote_core::Step::Hunt,
                &plan,
                &snapshot,
                &mut hunt_meter,
            )?;
            let (found, verdict, title) = match hunt {
                symbiote_core::Reply::Hunt(Some(claim)) => {
                    let mut prove_meter = symbiote_engine::Meter::default();
                    let proved = team.execute(
                        &symbiote_core::Step::Prove(claim.clone()),
                        &plan,
                        &snapshot,
                        &mut prove_meter,
                    )?;
                    let v = match proved {
                        symbiote_core::Reply::Prove(obs) if matches!(&obs[0], symbiote_core::Observation::Assertion(f) if !f.is_empty() && obs.iter().all(|o| o == &obs[0])) => {
                            "reproduced"
                        }
                        symbiote_core::Reply::Prove(obs)
                            if obs
                                .iter()
                                .all(|o| matches!(o, symbiote_core::Observation::Pass)) =>
                        {
                            "did_not_fail"
                        }
                        _ => "unproven",
                    };
                    (true, v, Some(claim.title))
                }
                _ => (false, "no_finding", None),
            };
            let usd: f64 = hunt_meter
                .calls
                .iter()
                .map(|c| {
                    c.reported_usd
                        .or_else(|| c.estimated_nano_usd.map(|n| n as f64 / 1e9))
                        .unwrap_or(0.0)
                })
                .sum();
            pace.finish()?;
            report(
                json!({
                    "commit": plan.base.head,
                    "target": plan.target,
                    "lens": plan.lens,
                    "model": hunt_meter.model,
                    "found": found,
                    "verdict": verdict,
                    "title": title,
                    "covered": hunt_meter.covered,
                    "usd": usd,
                    "duration_ms": symbiote_engine::now_ms()?.saturating_sub(started),
                }),
                json,
            );
        }
    }
    Ok(())
}
