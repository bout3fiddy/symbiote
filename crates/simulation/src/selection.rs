use anyhow::{Context, Result};
use symbiote_core::knobs::{Effort, KNOBS, Knobs, Side, Trial};
use symbiote_core::{
    BanditChoice, BanditRun, BanditTarget, FILE_HALF_LIFE_MS, HARNESS_EPOCH, Lens, pick_ucb,
};
use symbiote_providers::catalog::{ERGO, FIXER, HUNTER, SECOND};

const BREAK_MODELS: [&str; 4] = [HUNTER, FIXER, SECOND, ERGO];
const GUARD_MODELS: [&str; 4] = [ERGO, FIXER, SECOND, HUNTER];
const NOW_MS: u64 = 100 * FILE_HALF_LIFE_MS as u64;

pub(super) fn replay() -> Result<()> {
    files()?;
    lenses()?;
    sides();
    hunters()
}

fn file(target: &str, weight: f64) -> BanditTarget {
    BanditTarget {
        target: target.into(),
        weight,
        changed: false,
        changed_break: false,
        interrupted: false,
    }
}

fn hunt(target: &str, lens: Lens, model: &str, confirmed: bool) -> BanditRun {
    BanditRun {
        target: target.into(),
        lens,
        model: model.into(),
        confirmed,
        ended_ms: Some(NOW_MS - 1000),
        in_flight: false,
        epoch: HARNESS_EPOCH,
        missed: false,
    }
}

fn pick(targets: &[BanditTarget], runs: &[BanditRun]) -> Result<BanditChoice> {
    pick_ucb(targets, runs, &BREAK_MODELS, &GUARD_MODELS, NOW_MS).context("missing pick")
}

fn files() -> Result<()> {
    let even = ["a.ts", "b.ts"].map(|target| BanditTarget {
        changed: true,
        ..file(target, 1.0)
    });
    assert_eq!(pick(&even, &[])?.target, "a.ts");
    let heavy = pick(&[file("a.ts", 1.0), file("b.ts", 3.0)], &[])?;
    assert_eq!(heavy.target, "b.ts", "area weight failed");
    let flying = BanditRun {
        ended_ms: None,
        in_flight: true,
        ..hunt("a.ts", Lens::Guards, ERGO, false)
    };
    let spread = pick(&even, &[flying])?;
    assert_eq!(spread.target, "b.ts", "parallel hunts met in one file");
    let missed = BanditRun {
        missed: true,
        ..hunt("a.ts", Lens::Guards, ERGO, false)
    };
    let again = pick(&even, &[missed])?;
    assert_eq!(again.target, "a.ts", "a hunt without an answer was a look");
    assert_eq!(again.model, FIXER, "the same hunter failed one file twice");
    let mut once = ["a.ts", "b.ts"].map(|target| hunt(target, Lens::Guards, ERGO, false));
    assert_eq!(pick(&even, &once)?.target, "a.ts");
    once[1].confirmed = true;
    assert_eq!(pick(&even, &once)?.target, "b.ts", "a fruitful file waited");
    once[1].confirmed = false;
    once[1].ended_ms = Some(NOW_MS - 5 * FILE_HALF_LIFE_MS as u64);
    assert_eq!(pick(&even, &once)?.target, "b.ts", "half-life decay failed");
    Ok(())
}

fn lenses() -> Result<()> {
    let even = [file("a.ts", 1.0), file("b.ts", 1.0)];
    assert_eq!(pick(&even, &[])?.lens, Lens::Guards);
    for (better, worse) in [(Lens::Break, Lens::Guards), (Lens::Guards, Lens::Break)] {
        let mut runs = Vec::new();
        for turn in 0..10 {
            runs.push(hunt("old.ts", worse, ERGO, turn == 0));
            runs.push(hunt("old.ts", better, ERGO, turn % 3 == 0));
        }
        let mut led = Vec::new();
        for _ in 0..8 {
            let next = pick(&even, &runs)?;
            runs.push(hunt(&next.target, next.lens, ERGO, false));
            led.push(next.lens);
        }
        assert_eq!(led[..2], [better; 2], "a poor lens led");
        assert!(led.contains(&worse), "a lens was given up");
    }
    Ok(())
}

fn sides() {
    let b = Knobs {
        review: Effort::Low,
        ..KNOBS
    };
    let trial = Trial { name: "now", b };
    let mut turns = Vec::new();
    for (hunter, side) in [
        (ERGO, Side::A),
        (FIXER, Side::A),
        (ERGO, Side::B),
        (ERGO, Side::A),
        (FIXER, Side::B),
    ] {
        let turn = trial.turn(Some(hunter), None, &turns);
        assert_eq!(turn.side, side, "one side got the better hunters");
        turns.push(turn);
    }
    let kept = trial.turn(None, Some(&turns[2]), &turns);
    assert_eq!(kept, turns[2], "a run changed sides on the way");
    let next = Trial { name: "next", b };
    let fresh = next.turn(Some(ERGO), Some(&turns[2]), &turns[..1]);
    assert_eq!(fresh.side, Side::A, "an earlier trial still counts");
    assert_eq!([Side::A, Side::B].map(|side| trial.knobs(side)), [KNOBS, b]);
}

fn hunters() -> Result<()> {
    let fresh = [BanditTarget {
        changed: true,
        ..file("fresh.ts", 1.0)
    }];
    let mut runs = Vec::new();
    for model in GUARD_MODELS {
        let next = pick(&fresh, &runs)?.model;
        assert_eq!(next, model, "a hunter missed its first turn");
        runs.push(hunt("old.ts", Lens::Guards, &next, false));
    }
    assert_eq!(pick(&fresh, &runs)?.model, ERGO);
    runs[0].target = "fresh.ts".into();
    assert_eq!(
        pick(&fresh, &runs)?.model,
        FIXER,
        "a file met one hunter twice"
    );
    for turn in 0..8 {
        for model in GUARD_MODELS {
            runs.push(hunt(
                "old.ts",
                Lens::Guards,
                model,
                model == SECOND && turn > 3,
            ));
        }
    }
    assert_eq!(pick(&fresh, &runs)?.model, SECOND, "the best hunter waited");
    let mut stale = runs.clone();
    for run in stale.iter_mut().filter(|run| run.model == HUNTER) {
        run.epoch = HARNESS_EPOCH - 1;
    }
    let again = pick(&fresh, &stale)?.model;
    assert_eq!(
        again, HUNTER,
        "an older harness still counts against a hunter"
    );
    let mut turns = [0; GUARD_MODELS.len()];
    for turn in 0..216 {
        for run in &mut runs {
            run.ended_ms = run.ended_ms.map(|ms| ms - 20 * 60_000);
        }
        let next = pick(&fresh, &runs)?.model;
        let index = GUARD_MODELS.iter().position(|model| *model == next);
        turns[index.context("unknown hunter")?] += 1;
        runs.push(hunt(
            "old.ts",
            Lens::Guards,
            &next,
            next == SECOND && turn % 2 == 0,
        ));
    }
    assert!(turns[2] > 108, "the best hunter waited: {turns:?}");
    assert!(turns.iter().all(|t| *t > 2), "a hunter waited: {turns:?}");
    Ok(())
}
