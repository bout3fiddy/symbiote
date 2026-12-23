use crate::{Sandbox, budget::Pace};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs;
use symbiote_engine::{RUNNER, Repo, now_ms, simulator::Slice, simulator::Verdict};

const STEPS_MAX: u64 = 500;

pub fn slice(repo: &Repo, pace: &Pace, vm: &mut impl Sandbox) -> Result<bool> {
    if !repo.simulates()? || !pace.spare(now_ms()?) || !pace.sim_buffer_ready() {
        return Ok(false);
    }
    slice_on(repo, vm, pace.resting())
}

pub fn slice_on(repo: &Repo, vm: &mut impl Sandbox, is_resting: bool) -> Result<bool> {
    repo.simulate(is_resting, |slice| dispatch(vm, slice))
}

fn dispatch(vm: &mut impl Sandbox, slice: &Slice<'_>) -> Result<Verdict> {
    let (first, count) = (slice.first, slice.count);
    assert!(count > 0);
    assert!(!slice.command.is_empty());
    assert!(first <= u32::MAX as u64 - count);
    let config = json!({
        "recipe": slice.plan.recipe,
        "seeds": [first, count],
        "seeds_command": slice.command,
        "seeds_mutant": slice.is_mutant,
    });
    let config = serde_json::to_string(&config.to_string())?;
    let runner = include_str!("runner.py");
    let script = format!("import json\nconfig=json.loads({config})\n{runner}");
    fs::write(slice.root.join(RUNNER), script)?;
    let text = String::from_utf8(vm.run(slice.root)?)?;
    let mut lines = text.lines().filter_map(|line| line.strip_prefix("SEEDS="));
    let line = lines.next().context("invalid simulation output")?;
    ensure!(lines.next().is_none(), "multiple simulation outputs");
    let said: Value = serde_json::from_str(line)?;
    if said["skipped"] == true {
        return Ok(Verdict::Skipped);
    }
    let Some(seed) = said["failed"].as_u64() else {
        ensure!(said["passed"] == count, "incomplete simulation");
        return Ok(Verdict::Passed);
    };
    let steps = said["steps"].as_u64().unwrap_or_default();
    ensure!(
        (first..first + count).contains(&seed) && (1..=STEPS_MAX).contains(&steps),
        "invalid simulator failure"
    );
    Ok(Verdict::Failed { seed, steps })
}
