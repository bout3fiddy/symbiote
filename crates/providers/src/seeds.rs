use crate::{Sandbox, budget::Pace};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use symbiote_core::Claim;
use symbiote_engine::{PROBE_BYTES_MAX, RUNNER, Repo, Runtime, SimClaim, atomic, now_ms};
const FILE: &str = "simulation.json";
const COUNT: u64 = 500;
const FIRST: u64 = 1000;
const MUTATION_PERIOD: u64 = 5;
const MAX_INPUT_BYTES: u64 = 65536;
const ESCAPE_SHAS_MAX: usize = 64;
const TEMPLATE_BYTES_MAX: usize = 16 * 1024;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<Runtime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    probe_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    escape_shas: Vec<String>,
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
    slice_on(repo, vm, pace.resting())
}

pub fn slice_on(repo: &Repo, vm: &mut impl Sandbox, resting: bool) -> Result<bool> {
    let file = repo.state_dir.join(FILE);
    if !file.try_exists()? {
        return Ok(false);
    }
    let _guard = repo.lock()?;
    ensure!(
        file.symlink_metadata()?.is_file() && file.metadata()?.len() <= MAX_INPUT_BYTES,
        "invalid seed ledger"
    );
    let mut p: Progress = serde_json::from_slice(&fs::read(file)?)?;
    if let Some(cmd) = &p.command {
        ensure!(
            (1..=32).contains(&cmd.len())
                && cmd
                    .iter()
                    .all(|a| !a.is_empty() && a.len() <= 1024 && !a.chars().any(char::is_control)),
            "invalid simulator command"
        );
    }
    if let Some(tpl) = &p.probe_template {
        ensure!(
            !tpl.trim().is_empty() && tpl.len() <= TEMPLATE_BYTES_MAX && !tpl.contains('\0'),
            "invalid simulator probe template"
        );
    }
    let mut state = repo.state()?;
    if !p.enabled
        || p.pending
        || state.suspended.is_some()
        || state.delivery.is_some()
        || !state.jobs.is_empty()
        || state.active.is_some()
    {
        return Ok(false);
    }
    let runtime = p.runtime.unwrap_or(Runtime::Bun);
    let inv = repo.discover(Some(runtime))?;
    if p.head == inv.base.head && (p.failure.is_some() || !resting) {
        return Ok(false);
    }
    let inv_scope: std::collections::BTreeSet<_> = inv
        .path_scope(runtime)
        .into_iter()
        .filter(|(_, s)| *s == "eligible")
        .map(|(path, _)| path.to_string())
        .collect();
    let plan = repo.plan(inv, runtime, &state.revision, state.cursor)?;
    let snapshot = repo.snapshot(&plan)?;
    let root = snapshot.path();
    if runtime == Runtime::Bun && p.command.is_none() {
        let pkg: Value = serde_json::from_slice(&fs::read(root.join("package.json"))?)?;
        ensure!(pkg["scripts"]["simulate"].is_string(), "missing simulation");
    }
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
                || name.contains("_test.")
                || name
                    .rsplit('/')
                    .next()
                    .is_some_and(|n| n.starts_with("test_"))
                || p.support_roots
                    .iter()
                    .any(|root| !root.is_empty() && root.ends_with('/') && name.starts_with(root))
            {
                continue;
            }
            if !inv_scope.contains(name) {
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
    let cfg = json!({
        "recipe": plan.recipe,
        "seeds": [first, count],
        "seeds_command": p.command,
    });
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
    match (result, mutation) {
        (Err(e), _) => {
            p.failure = Some(json!({"error":"unconfirmed_simulation","first":first}));
            save(repo, &p)?;
            return Err(e);
        }
        (Ok(failure), Some(sha)) => {
            if failure.is_none() {
                p.escapes += 1;
                if !p.escape_shas.contains(&sha) {
                    p.escape_shas.push(sha);
                    while p.escape_shas.len() > ESCAPE_SHAS_MAX {
                        p.escape_shas.remove(0);
                    }
                }
            } else {
                p.kills += 1;
            }
        }
        (Ok(failure), None) => {
            let next = failure
                .as_ref()
                .and_then(|v| v["failed"].as_u64())
                .map_or(first + count, |n| n + 1);
            p.seeds += next - first;
            p.next = next;
            if let Some(v) = &failure
                && let (Some(seed), Some(steps)) = (v["failed"].as_u64(), v["steps"].as_u64())
                && let Some(template) = &p.probe_template
            {
                let probe = template
                    .replace("{seed}", &seed.to_string())
                    .replace("{steps}", &steps.to_string());
                let target = p
                    .target
                    .as_deref()
                    .filter(|t| plan.editable.contains_key(*t))
                    .unwrap_or(&plan.target)
                    .to_owned();
                if probe.len() <= PROBE_BYTES_MAX {
                    state.push_sim_claim(SimClaim {
                        seed,
                        steps,
                        runtime,
                        target,
                        claim: Claim {
                            title: format!("Simulator seed {seed} fails within {steps} steps"),
                            probe,
                            existing: None,
                            kind: Some(symbiote_core::FindingKind::Bug),
                            severity: Some(symbiote_core::Severity::High),
                            claim: Some(format!(
                                "Deterministic simulation failed on seed {seed} within {steps} steps"
                            )),
                            evidence: None,
                        },
                    });
                    repo.save(&state)?;
                }
            }
            p.failure = failure;
        }
    }
    p.slices += 1;
    save(repo, &p)?;
    Ok(true)
}
