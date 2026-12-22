use anyhow::{Context, Result};
use symbiote_core::{
    BanditRun, BanditTarget, HARNESS_EPOCH, Lens, UCB_HALF_LIFE_MS, UCB_PROBATION_RUNS,
    UCB_PROBE_INTERVAL, UCB_PROBE_WINDOW_MS, pick_ucb, pick_ucb_epoch,
};
const BREAK_MODELS: [&str; 4] = [
    "deepseek/deepseek-v4.1-flash-1214",
    "glm-5.3",
    "moonshotai/kimi-k3.1-pro",
    "amazon/ergo",
];
const GUARD_MODELS: [&str; 4] = [
    "amazon/ergo",
    "glm-5.3",
    "moonshotai/kimi-k3.1-pro",
    "deepseek/deepseek-v4.1-flash-1214",
];

pub(super) fn replay() -> Result<()> {
    let now = 100 * (UCB_HALF_LIFE_MS as u64);
    let targets = vec![
        BanditTarget {
            target: "a.ts".into(),
            weight: 1.0,
            changed: false,
            changed_break: false,
            interrupted: false,
        },
        BanditTarget {
            target: "b.ts".into(),
            weight: 1.0,
            changed: false,
            changed_break: false,
            interrupted: false,
        },
    ];

    cold_start(&targets, now)?;
    cost(&targets, now)?;
    decay(&targets, now)?;
    selection(&targets, now)?;
    probation(now)
}

fn cold_start(targets: &[BanditTarget], now: u64) -> Result<()> {
    let cold =
        pick_ucb(targets, &[], &BREAK_MODELS, &GUARD_MODELS, now).context("missing cold pick")?;
    assert!(cold.target == "a.ts");
    assert!(cold.lens == Lens::Guards);
    assert!(
        cold.model == "amazon/ergo",
        "guards 2x cold start failed: {cold:?}"
    );
    let mut weighted = targets.to_vec();
    weighted[1].weight = 3.0;
    let wpick = pick_ucb(&weighted, &[], &BREAK_MODELS, &GUARD_MODELS, now)
        .context("missing weighted pick")?;
    assert!(wpick.target == "b.ts");
    assert!(wpick.lens == Lens::Guards, "area weight failed: {wpick:?}");
    let inflight = vec![BanditRun {
        target: "a.ts".into(),
        lens: Lens::Guards,
        model: "amazon/ergo".into(),
        confirmed: false,
        usd: 0.0,
        ended_ms: None,
        in_flight: true,
        epoch: 0,
    }];
    let spread = pick_ucb(targets, &inflight, &BREAK_MODELS, &GUARD_MODELS, now)
        .context("missing spread pick")?;
    assert!(spread.target == "b.ts");
    assert!(
        spread.lens == Lens::Guards,
        "virtual loss did not spread parallel worker: {spread:?}"
    );

    Ok(())
}

fn cost(targets: &[BanditTarget], now: u64) -> Result<()> {
    let yield_runs = vec![
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: true,
            usd: 0.05,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 1.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 1.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 1.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
    ];
    let ypick = pick_ucb(targets, &yield_runs, &BREAK_MODELS, &GUARD_MODELS, now)
        .context("missing yield pick")?;
    assert!(ypick.target == "a.ts");
    assert!(
        ypick.lens == Lens::Break,
        "higher yield-per-dollar did not win: {ypick:?}"
    );

    Ok(())
}

fn decay(targets: &[BanditTarget], now: u64) -> Result<()> {
    let decay_runs = vec![
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 5 * (UCB_HALF_LIFE_MS as u64)),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
    ];
    let dpick = pick_ucb(targets, &decay_runs, &BREAK_MODELS, &GUARD_MODELS, now)
        .context("missing decay pick")?;
    assert!(dpick.target == "a.ts");
    assert!(
        dpick.lens == Lens::Guards,
        "half-life decay failed: {dpick:?}"
    );

    Ok(())
}

fn selection(targets: &[BanditTarget], now: u64) -> Result<()> {
    let model_runs = vec![
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "a.ts".into(),
            lens: Lens::Break,
            model: "deepseek/deepseek-v4.1-flash-1214".into(),
            confirmed: false,
            usd: 2.0,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
        BanditRun {
            target: "b.ts".into(),
            lens: Lens::Guards,
            model: "moonshotai/kimi-k3.1-pro".into(),
            confirmed: true,
            usd: 0.05,
            ended_ms: Some(now - 1000),
            in_flight: false,
            epoch: 0,
        },
    ];
    let mpick = pick_ucb(
        &targets[..1],
        &model_runs,
        &BREAK_MODELS,
        &GUARD_MODELS,
        now,
    )
    .context("missing model pick")?;
    assert!(mpick.lens == Lens::Guards);
    assert!(
        mpick.model == "moonshotai/kimi-k3.1-pro",
        "adaptive hunter model selection failed: {mpick:?}"
    );

    Ok(())
}

fn epoch_history(now: u64) -> Vec<BanditRun> {
    let mut epoch_runs = Vec::new();
    for i in 0..20u64 {
        epoch_runs.push(BanditRun {
            target: format!("old{i}.ts"),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 0.1,
            ended_ms: Some(now - 3_600_000),
            in_flight: false,
            epoch: 0,
        });
    }
    for i in 0..30u64 {
        let model = match i % 3 {
            0 => "deepseek/deepseek-v4.1-flash-1214",
            1 => "glm-5.3",
            _ => "moonshotai/kimi-k3.1-pro",
        };
        epoch_runs.push(BanditRun {
            target: format!("cur{i}.ts"),
            lens: Lens::Guards,
            model: model.into(),
            confirmed: i % 5 == 0,
            usd: 0.05,
            ended_ms: Some(now - 60_000 + i * 1000),
            in_flight: false,
            epoch: HARNESS_EPOCH,
        });
    }

    epoch_runs
}

fn probation(now: u64) -> Result<()> {
    let mut epoch_runs = epoch_history(now);
    let fresh = vec![BanditTarget {
        target: "fresh.ts".into(),
        weight: 1.0,
        changed: false,
        changed_break: false,
        interrupted: false,
    }];
    probation_start(&fresh, &mut epoch_runs, now)?;
    for i in 0..UCB_PROBATION_RUNS {
        epoch_runs.push(BanditRun {
            target: format!("prob{i}.ts"),
            lens: Lens::Guards,
            model: "amazon/ergo".into(),
            confirmed: false,
            usd: 0.5,
            ended_ms: Some(now - 10_000 + i as u64 * 1000),
            in_flight: false,
            epoch: HARNESS_EPOCH,
        });
    }
    let benched_again = pick_ucb_epoch(
        &fresh,
        &epoch_runs,
        &BREAK_MODELS,
        &GUARD_MODELS,
        now,
        HARNESS_EPOCH,
    )
    .context("missing post-probation pick")?;
    assert!(
        benched_again.model != "amazon/ergo",
        "model that failed all probation runs was not re-benched: {benched_again:?}"
    );

    periodic(&fresh, epoch_runs, now)
}

fn periodic(fresh: &[BanditTarget], mut epoch_runs: Vec<BanditRun>, now: u64) -> Result<()> {
    let later = now + UCB_PROBE_WINDOW_MS + 60_000;
    for i in 0..UCB_PROBE_INTERVAL {
        let model = match i % 3 {
            0 => "deepseek/deepseek-v4.1-flash-1214",
            1 => "glm-5.3",
            _ => "moonshotai/kimi-k3.1-pro",
        };
        epoch_runs.push(BanditRun {
            target: format!("later{i}.ts"),
            lens: Lens::Guards,
            model: model.into(),
            confirmed: i % 4 == 0,
            usd: 0.05,
            ended_ms: Some(later - 60_000 + i as u64 * 1000),
            in_flight: false,
            epoch: HARNESS_EPOCH,
        });
    }
    let periodic = pick_ucb_epoch(
        fresh,
        &epoch_runs,
        &BREAK_MODELS,
        &GUARD_MODELS,
        later,
        HARNESS_EPOCH,
    )
    .context("missing periodic unbench pick")?;
    assert!(
        periodic.model == "amazon/ergo",
        "benched model did not get 24h periodic probe: {periodic:?}"
    );
    Ok(())
}

fn probation_start(
    fresh: &[BanditTarget],
    epoch_runs: &mut Vec<BanditRun>,
    now: u64,
) -> Result<()> {
    let epick = pick_ucb_epoch(
        fresh,
        epoch_runs,
        &BREAK_MODELS,
        &GUARD_MODELS,
        now,
        HARNESS_EPOCH,
    )
    .context("missing epoch probation pick")?;
    assert!(
        epick.model == "amazon/ergo",
        "benched model did not get harness-epoch probation: {epick:?}"
    );
    epoch_runs.push(BanditRun {
        target: "fresh.ts".into(),
        lens: Lens::Guards,
        model: "amazon/ergo".into(),
        confirmed: false,
        usd: 0.0,
        ended_ms: None,
        in_flight: true,
        epoch: HARNESS_EPOCH,
    });
    let parallel_pick = pick_ucb_epoch(
        fresh,
        epoch_runs,
        &BREAK_MODELS,
        &GUARD_MODELS,
        now,
        HARNESS_EPOCH,
    )
    .context("missing parallel pick")?;
    assert!(
        parallel_pick.model != "amazon/ergo",
        "probation stampeded parallel workers with duplicate ergo probe: {parallel_pick:?}"
    );
    epoch_runs.pop();

    Ok(())
}
