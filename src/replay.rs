use super::{Access, Boundless, Ordering, Project, Runtime, STOP, budget, connect, help, report};
use anyhow::Result;
use serde_json::json;
use symbiote_core::{Observation, Reply, Step, reproduced};
use symbiote_engine::{Meter, Plan, Snapshot, Workers};
use symbiote_providers::{Boat, Team};

#[derive(clap::Args)]
pub(super) struct Args {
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
}

pub(super) fn run(args: Args, json: bool) -> Result<()> {
    let Args {
        project,
        commit,
        target,
        lens,
        model,
        runtime,
    } = args;
    let connection = connect(&project.path, Access::Preview)?;
    let repo = &connection.repo;
    let chosen_lens = if lens == "break" {
        symbiote_core::Lens::Break
    } else {
        symbiote_core::Lens::Guards
    };
    let plan = repo.plan_at(&commit, &target, chosen_lens, &model, runtime)?;
    assert_eq!(plan.lens, chosen_lens);
    assert_eq!(plan.target, target);
    assert_eq!(plan.base.branch, "replay");
    assert!(runtime.is_none_or(|selected| selected == plan.recipe.runtime));
    if !model.is_empty() {
        assert_eq!(plan.hunter_model.as_deref(), Some(model.as_str()));
    }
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
    let (found, verdict, title) = prove(hunt, &mut team, &plan, &snapshot)?;
    assert_eq!(found, title.is_some());
    assert_eq!(!found, verdict == "no_finding");
    let usd = cost(&hunt_meter)?;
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
    Ok(())
}

fn cost(hunt_meter: &Meter) -> Result<f64> {
    let usd: f64 = hunt_meter
        .calls
        .iter()
        .map(|c| {
            c.reported_usd
                .or_else(|| c.estimated_nano_usd.map(|n| n as f64 / 1e9))
                .unwrap_or(0.0)
        })
        .sum();
    anyhow::ensure!(usd.is_finite() && usd >= 0.0, "invalid usage reported");
    Ok(usd)
}

fn prove(
    hunt: Reply,
    team: &mut impl Workers,
    plan: &Plan,
    snapshot: &Snapshot,
) -> Result<(bool, &'static str, Option<String>)> {
    let Reply::Hunt(Some(claim)) = hunt else {
        return Ok((false, "no_finding", None));
    };
    let title = claim.title.clone();
    let proved = team.execute(&Step::Prove(claim), plan, snapshot, &mut Meter::default())?;
    let verdict = match proved {
        Reply::Prove(obs) if reproduced(&obs).is_some() => "reproduced",
        Reply::Prove(obs) if obs.iter().all(|o| matches!(o, Observation::Pass)) => "did_not_fail",
        _ => "unproven",
    };
    Ok((true, verdict, Some(title)))
}
