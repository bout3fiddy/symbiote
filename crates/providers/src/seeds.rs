use crate::Sandbox;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs;
use symbiote_core::{Reply, Slice, Verdict};
use symbiote_engine::{Plan, RUNNER, Snapshot};

const STEPS_MAX: u64 = 500;

pub(crate) fn simulate(
    vm: &mut impl Sandbox,
    slice: &Slice,
    (plan, snapshot): (&Plan, &Snapshot),
) -> Result<Reply> {
    let (first, count, root) = (slice.first, slice.count, snapshot.path());
    assert!(count > 0);
    assert!(first <= u32::MAX as u64 - count);
    let command = plan.recipe.runtime;
    let command = command.seed_command(root, slice.command.as_deref())?;
    let config = json!({
        "recipe": plan.recipe,
        "seeds": [first, count],
        "seeds_command": command,
        "seeds_mutant": slice.undone.is_some(),
    });
    let config = serde_json::to_string(&config.to_string())?;
    let runner = include_str!("runner.py");
    let script = format!("import json\nconfig=json.loads({config})\n{runner}");
    fs::write(root.join(RUNNER), script)?;
    let text = String::from_utf8(vm.run(root)?)?;
    let mut lines = text.lines().filter_map(|line| line.strip_prefix("SEEDS="));
    let line = lines.next().context("invalid simulation output")?;
    ensure!(lines.next().is_none(), "multiple simulation outputs");
    let said: Value = serde_json::from_str(line)?;
    if said["skipped"] == true {
        return Ok(Reply::Simulate(Verdict::Skipped));
    }
    let Some(seed) = said["failed"].as_u64() else {
        ensure!(said["passed"] == count, "incomplete simulation");
        return Ok(Reply::Simulate(Verdict::Passed));
    };
    let steps = said["steps"].as_u64().unwrap_or_default();
    ensure!(
        (first..first + count).contains(&seed) && (1..=STEPS_MAX).contains(&steps),
        "invalid simulator failure"
    );
    Ok(Reply::Simulate(Verdict::Failed { seed, steps }))
}
