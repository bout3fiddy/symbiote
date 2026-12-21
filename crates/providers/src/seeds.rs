use crate::{Sandbox, budget::Pace};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use symbiote_engine::{RUNNER, Repo, Runtime, atomic, now_ms};
const FILE: &str = "simulation.json";
const COUNT: u64 = 500;
const FIRST: u64 = 1000;
const MUTATION_PERIOD: u64 = 5;
const MAX_INPUT_BYTES: u64 = 65536;

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Progress {
    enabled: bool,
    next: u64,
    slices: u64,
    seeds: u64,
    escapes: u64,
    kills: u64,
    skipped: u64,
    head: String,
    failure: Option<Value>,
    pending: bool,
    mutants: Vec<String>,
    support_roots: Vec<String>,
    cursor: usize,
}

fn save(repo: &Repo, p: &Progress) -> Result<()> {
    let bytes = serde_json::to_vec(p)?;
    ensure!(
        bytes.len() as u64 <= MAX_INPUT_BYTES,
        "oversized seed ledger"
    );
    atomic(&repo.state_dir, FILE, &bytes)
}

pub fn slice(repo: &Repo, pace: &Pace, vm: &mut impl Sandbox) -> Result<bool> {
    let file = repo.state_dir.join(FILE);
    if !file.try_exists()? || !pace.spare(now_ms()?) {
        return Ok(false);
    }
    let _guard = repo.lock()?;
    ensure!(
        file.symlink_metadata()?.is_file() && file.metadata()?.len() <= MAX_INPUT_BYTES,
        "invalid seed ledger"
    );
    let mut p: Progress = serde_json::from_slice(&fs::read(file)?)?;
    let state = repo.state()?;
    if !p.enabled
        || p.pending
        || state.suspended.is_some()
        || state.delivery.is_some()
        || !state.jobs.is_empty()
        || state.active.is_some()
    {
        return Ok(false);
    }
    let rt = Some(Runtime::Bun);
    let inv = repo.discover(rt)?;
    if (p.head == inv.base.head && (p.failure.is_some() || !pace.resting()))
        || !state.baseline.starts_with(&inv.base.head)
    {
        return Ok(false);
    }
    let inv_scope: std::collections::BTreeSet<_> = inv
        .path_scope(Runtime::Bun)
        .into_iter()
        .filter(|(_, s)| *s == "eligible")
        .map(|(path, _)| path.to_string())
        .collect();
    let plan = repo.plan(inv, Runtime::Bun, &state.revision, state.cursor)?;
    let snapshot = repo.snapshot(&plan)?;
    let root = snapshot.path();
    let pkg: Value = serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
    ensure!(pkg["scripts"]["simulate"].is_string(), "missing simulation");
    let mutation = if !p.mutants.is_empty() && (p.slices + 1).is_multiple_of(MUTATION_PERIOD) {
        let sha = &p.mutants[p.cursor % p.mutants.len()];
        ensure!(
            sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid mutation"
        );
        p.cursor = p.cursor.wrapping_add(1);
        let files = repo.git(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            &format!("{sha}^"),
            sha,
        ])?;
        let mut edits = vec![];
        for name in files.split_terminator('\0') {
            if name.contains(".test.")
                || p.support_roots
                    .iter()
                    .any(|root| !root.is_empty() && root.ends_with('/') && name.starts_with(root))
            {
                continue;
            }
            if !inv_scope.contains(name) || !name.ends_with(".ts") {
                edits.clear();
                break;
            }
            let Ok(current) = fs::read(root.join(name)) else {
                edits.clear();
                break;
            };
            if repo
                .bytes(
                    &["cat-file", "blob", &format!("{sha}:{name}")],
                    vec![],
                    1024 * 1024,
                )
                .ok()
                != Some(current)
            {
                edits.clear();
                break;
            }
            let Ok(before) = repo.bytes(
                &["cat-file", "blob", &format!("{sha}^:{name}")],
                vec![],
                1024 * 1024,
            ) else {
                edits.clear();
                break;
            };
            edits.push((name, before));
        }
        if edits.is_empty() {
            p.skipped += 1;
            None
        } else {
            for (name, before) in edits {
                fs::write(root.join(name), before)?;
            }
            Some(sha.clone())
        }
    } else {
        None
    };
    let first = FIRST.max(p.next);
    let count = if mutation.is_some() { 200 } else { COUNT };
    ensure!(first <= u32::MAX as u64 - count, "seed space exhausted");
    let cfg = json!({"recipe":plan.recipe,"seeds":[first,count]});
    let arg = serde_json::to_string(&cfg.to_string())?;
    fs::write(
        root.join(RUNNER),
        format!(
            "import json\nconfig=json.loads({arg})\n{}",
            include_str!("runner.py")
        ),
    )?;
    p.pending = true;
    save(repo, &p)?;
    let result = vm.run(root).and_then(|b| {
        let text = String::from_utf8(b)?;
        let mut lines = text.lines().filter_map(|line| line.strip_prefix("SEEDS="));
        let line = lines.next().context("invalid simulation output")?;
        ensure!(lines.next().is_none(), "multiple simulation outputs");
        let v: Value = serde_json::from_str(line)?;
        if let Some(n) = v["failed"].as_u64() {
            ensure!(
                (first..first + count).contains(&n)
                    && v["steps"].as_u64().is_some_and(|s| (1..=500).contains(&s)),
                "invalid simulator failure"
            );
            Ok(Some(v))
        } else {
            ensure!(v["passed"] == count, "incomplete simulation");
            Ok(None)
        }
    });
    p.pending = false;
    p.head = plan.base.head;
    match result {
        Err(e) => {
            p.failure = Some(json!({"error":"unconfirmed_simulation","first":first}));
            save(repo, &p)?;
            return Err(e);
        }
        Ok(failure) if mutation.is_some() => {
            if failure.is_none() {
                p.escapes += 1
            } else {
                p.kills += 1
            }
        }
        Ok(failure) => {
            let next = failure
                .as_ref()
                .and_then(|v| v["failed"].as_u64())
                .map_or(first + count, |n| n + 1);
            p.seeds += next - first;
            p.next = next;
            p.failure = failure;
        }
    }
    p.slices += 1;
    save(repo, &p)?;
    Ok(true)
}
