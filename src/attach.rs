use super::{
    Access, Attach, DAY_SECS, Event, Repo, STOP, connect, day, describe, preview, report, service,
};
use anyhow::{Context, Result, bail, ensure};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use symbiote_engine::{Controller, Options, State};
use symbiote_providers::{budget, factory, github};

pub(super) fn run(mut args: Attach, json: bool) -> Result<()> {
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
    let automatic = repo.automatic()?;
    let delivery = args.github || automatic;
    ensure!(
        !delivery || !(args.auto_land || args.agent.is_some()),
        "configured GitHub delivery conflicts with local landing or an external agent"
    );
    let _lease = repo.lease()?;
    if automatic || !(args.github || args.auto_land || args.agent.is_some()) {
        return service::run(repo, &args, json);
    }

    args.agent = args
        .agent
        .take()
        .map(|p| p.canonicalize())
        .transpose()
        .context("cannot find agent")?;
    if let Some(path) = &args.agent {
        ensure!(path.is_file(), "expected an agent executable");
    }
    ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed))?;
    let mut access = github::Access::default();
    while !STOP.load(Ordering::Relaxed) {
        let state = repo.state()?;
        let delay = if delivery && let Some(delivery) = state.deliveries().next() {
            let result = repo.accept(delivery.id, || access.open())?;
            let failed = result["delivery"]["gate"] == "failed" && result["outcome"] == "landed";
            report(result, json);
            ensure!(
                !failed,
                "checks failed after merging, inspect the repair before continuing"
            );
            args.interval
        } else {
            round(repo, &args, &mut access, &state, json)?
        };
        if args.once {
            break;
        }
        wait(delay);
    }
    Ok(())
}

fn round(
    repo: &Repo,
    args: &Attach,
    access: &mut github::Access,
    state: &State,
    json: bool,
) -> Result<u64> {
    assert!(!args.dry_run);
    assert!(args.rounds_per_day > 0);
    state.idle()?;
    let today = day()?;
    if state.budget.day == today && state.budget.rounds >= args.rounds_per_day {
        describe(
            Event::Budget {
                day: today,
                rounds: state.budget.rounds,
            },
            json,
        );
        return Ok(DAY_SECS - SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() % DAY_SECS);
    }
    let pace = factory::pace()?;
    if pace.wait_ms > 0 {
        report(
            serde_json::json!({"event":"provider_budget","wait_ms":pace.wait_ms}),
            json,
        );
        return Ok(pace.wait_ms.div_ceil(1000));
    }
    let preflight = args
        .github
        .then(|| repo.github_ready(|| access.open()))
        .transpose();
    if !args.once
        && let Err(error) = &preflight
        && let Some(hold) = error.downcast_ref::<symbiote_engine::acceptance::GateHold>()
    {
        report(
            serde_json::json!({
                "event":"waiting_for_checks","gate":hold.0,"wait_secs":args.interval
            }),
            json,
        );
        return Ok(args.interval);
    }
    let result = dispatch(repo, args, preflight?, &pace, json)?;
    if let Some(record) = &result {
        assert!(record.ticket.id > state.sequence);
    }
    pace.finish()?;
    drop(pace);
    if let Some(record) = &result
        && record.outcome == symbiote_core::Outcome::BaselineFailed
    {
        bail!("baseline failed, check the project commands on the committed revision");
    }
    if args.github
        && !STOP.load(Ordering::Relaxed)
        && let Some(record) = result
        && record.outcome == symbiote_core::Outcome::Ready
    {
        report(repo.accept(record.ticket.id, || access.open())?, json);
    }

    Ok(args.interval)
}

fn wait(seconds: u64) {
    for _ in 0..seconds {
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn dispatch(
    repo: &Repo,
    args: &Attach,
    github: Option<symbiote_engine::acceptance::Preflight>,
    pace: &budget::Pace,
    json: bool,
) -> Result<Option<symbiote_engine::Record>> {
    assert_eq!(args.github, github.is_some());
    assert!(!args.github || !args.auto_land);
    assert!(!args.github || args.agent.is_none());
    assert!(!args.dry_run);
    assert_eq!(pace.wait_ms, 0);
    let mut emit = |event| describe(event, json);

    let mut team = factory::workers(pace, || STOP.load(Ordering::Relaxed))?;
    let options = Options {
        github,
        auto_land: args.auto_land,
        runtime: args.runtime,
        stop: || STOP.load(Ordering::Relaxed),
        agent: args.agent.as_deref(),
        trial: symbiote_core::knobs::TRIAL,
        rounds_per_day: args.rounds_per_day,
        day: day()?,
    };
    Controller {
        repo,
        options,
        emit: &mut emit,
    }
    .round(&mut team)
}
