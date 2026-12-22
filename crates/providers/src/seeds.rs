use crate::{Sandbox, budget::Pace};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::Claim;
use symbiote_engine::{
    PROBE_BYTES_MAX, Plan, RUNNER, Repo, Runtime, SimClaim, State, atomic, now_ms, process,
};

const FILE: &str = "simulation.json";
const COUNT: u64 = 500;
const FIRST: u64 = 1000;
const MUTANT_FIRST: u64 = 0;
const MUTANT_COUNT: u64 = 200;
const MUTATION_PERIOD: u64 = 5;
const MAX_INPUT_BYTES: u64 = 65536;
const MANIFEST_BYTES_MAX: usize = 1024 * 1024;
const ESCAPE_SHAS_MAX: usize = 64;
const TEMPLATE_BYTES_MAX: usize = 16 * 1024;
const MUTANT_DIFF_BYTES_MAX: usize = 1024 * 1024;

const COMMAND_ARGUMENTS_MAX: usize = 32;
const ARGUMENT_BYTES_MAX: usize = 1024;
const APPLY_OUTPUT_BYTES_MAX: usize = 64 * 1024;
const APPLY_TIMEOUT_SECS: u64 = 30;
const STEPS_MAX: u64 = 500;
const _: () = {
    assert!(FIRST > MUTANT_FIRST);
    assert!(MUTANT_COUNT <= COUNT);
    assert!(MUTANT_FIRST + MUTANT_COUNT <= FIRST);
    assert!((TEMPLATE_BYTES_MAX as u64) < MAX_INPUT_BYTES);
    assert!(TEMPLATE_BYTES_MAX <= PROBE_BYTES_MAX);
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Progress {
    enabled: bool,
    next: u64,
    slices: u64,
    seeds: u64,
    escapes: u64,
    escapes_seen: u64,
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
    validate(p)?;
    let bytes = serde_json::to_vec(p)?;
    ensure!(
        bytes.len() as u64 <= MAX_INPUT_BYTES,
        "oversized seed ledger"
    );
    atomic(&repo.state_dir, FILE, &bytes)
}

pub fn slice(repo: &Repo, pace: &Pace, vm: &mut impl Sandbox) -> Result<bool> {
    let file = repo.state_dir.join(FILE);
    if !file.try_exists()? || !pace.spare(now_ms()?) || !pace.sim_buffer_ready() {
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
    ensure!(file.symlink_metadata()?.is_file(), "invalid seed ledger");
    let mut p: Progress =
        serde_json::from_slice(&symbiote_engine::bounded(&file, MAX_INPUT_BYTES as usize)?)?;
    validate(&p)?;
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
    clear_resolved(&mut p, &state, runtime);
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
        let pkg: Value = serde_json::from_slice(&symbiote_engine::bounded(
            &root.join("package.json"),
            MANIFEST_BYTES_MAX,
        )?)?;
        ensure!(pkg["scripts"]["simulate"].is_string(), "missing simulation");
    }

    let mutation = mutation(repo, root, &inv_scope, &mut p)?;
    let (first, count) = if mutation.is_some() {
        (MUTANT_FIRST, MUTANT_COUNT)
    } else {
        (FIRST.max(p.next), COUNT)
    };
    ensure!(first <= u32::MAX as u64 - count, "seed space exhausted");

    assert!(!p.pending);
    p.pending = true;
    save(repo, &p)?;
    let result = dispatch(vm, root, &plan, &p, first, count, mutation.is_some());
    p.pending = false;
    p.head = plan.base.head.clone();
    let slice = Slice {
        repo,
        state: &mut state,
        plan: &plan,
        first,
        count,
    };
    slice.record(&mut p, result, mutation)?;
    p.slices += 1;
    save(repo, &p)?;
    Ok(true)
}

fn clear_resolved(p: &mut Progress, state: &State, runtime: Runtime) {
    if let Some(failed_seed) = p.failure.as_ref().and_then(|v| v["failed"].as_u64())
        && !state
            .sim_claims
            .iter()
            .any(|c| c.seed == failed_seed && c.runtime == runtime)
        && p.next > failed_seed
    {
        p.failure = None;
    }
}

fn validate(p: &Progress) -> Result<()> {
    if let Some(cmd) = &p.command {
        ensure!(
            (1..=COMMAND_ARGUMENTS_MAX).contains(&cmd.len())
                && cmd.iter().all(|a| !a.is_empty()
                    && a.len() <= ARGUMENT_BYTES_MAX
                    && !a.chars().any(char::is_control)),
            "invalid simulator command"
        );
    }
    if let Some(tpl) = &p.probe_template {
        ensure!(
            !tpl.trim().is_empty() && tpl.len() <= TEMPLATE_BYTES_MAX && !tpl.contains('\0'),
            "invalid simulator probe template"
        );
    }

    ensure!(
        p.escape_shas.len() <= ESCAPE_SHAS_MAX,
        "invalid escape history"
    );
    ensure!(
        p.slices < u64::MAX && p.seeds <= u64::MAX - COUNT,
        "simulation counters exhausted"
    );
    ensure!(
        p.skipped <= u64::MAX - 2 && p.kills < u64::MAX && p.escapes < u64::MAX,
        "mutation counters exhausted"
    );
    Ok(())
}

fn mutation(
    repo: &Repo,
    root: &Path,
    inv_scope: &BTreeSet<String>,
    p: &mut Progress,
) -> Result<Option<String>> {
    if p.mutants.is_empty() || !(p.slices + 1).is_multiple_of(MUTATION_PERIOD) {
        return Ok(None);
    }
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
    let mut eligible_paths: Vec<String> = Vec::new();
    let mut valid_scope = true;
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
            valid_scope = false;
            break;
        }
        eligible_paths.push(name.to_owned());
    }

    if !valid_scope || eligible_paths.is_empty() || !apply(repo, root, sha, &eligible_paths) {
        p.skipped += 1;
        Ok(None)
    } else {
        assert!(eligible_paths.iter().all(|p| inv_scope.contains(p)));
        assert!(!eligible_paths.is_empty());
        Ok(Some(sha.clone()))
    }
}

fn apply(repo: &Repo, root: &Path, sha: &str, eligible_paths: &[String]) -> bool {
    assert_eq!(sha.len(), 40);
    assert!(!eligible_paths.is_empty());
    let mut diff_args: Vec<&str> = vec!["diff", "--no-renames", "--binary"];
    let parent = format!("{sha}^");
    diff_args.push(&parent);
    diff_args.push(sha);
    diff_args.push("--");
    for path in eligible_paths {
        diff_args.push(path);
    }
    repo.bytes(&diff_args, vec![], MUTANT_DIFF_BYTES_MAX)
        .ok()
        .filter(|patch| !patch.is_empty())
        .is_some_and(|patch| {
            process::run(
                Command::new("git")
                    .current_dir(root)
                    .env_remove("GIT_DIR")
                    .env_remove("GIT_WORK_TREE")
                    .args(["apply", "--reverse", "--whitespace=nowarn", "-"]),
                patch,
                APPLY_OUTPUT_BYTES_MAX,
                APPLY_TIMEOUT_SECS,
            )
            .is_ok()
        })
}

fn dispatch(
    vm: &mut impl Sandbox,
    root: &Path,
    plan: &Plan,
    p: &Progress,
    first: u64,
    count: u64,
    mutation: bool,
) -> Result<SeedResult> {
    assert!(p.pending);
    assert_eq!(mutation, first == MUTANT_FIRST);
    assert_eq!(count, if mutation { MUTANT_COUNT } else { COUNT });
    let cfg = json!({
        "recipe": plan.recipe,
        "seeds": [first, count],
        "seeds_command": p.command,
        "seeds_mutant": mutation,
    });
    let arg = serde_json::to_string(&cfg.to_string())?;
    fs::write(
        root.join(RUNNER),
        format!(
            "import json\nconfig=json.loads({arg})\n{}",
            include_str!("runner.py")
        ),
    )?;
    vm.run(root).and_then(|b| {
        let text = String::from_utf8(b)?;
        let mut lines = text.lines().filter_map(|line| line.strip_prefix("SEEDS="));
        let line = lines.next().context("invalid simulation output")?;
        ensure!(lines.next().is_none(), "multiple simulation outputs");
        let v: Value = serde_json::from_str(line)?;
        if v["skipped"] == true {
            return Ok(SeedResult::Skipped);
        }
        if let Some(n) = v["failed"].as_u64() {
            ensure!(
                (first..first + count).contains(&n)
                    && v["steps"]
                        .as_u64()
                        .is_some_and(|s| (1..=STEPS_MAX).contains(&s)),
                "invalid simulator failure"
            );
            Ok(SeedResult::Failed(v))
        } else {
            ensure!(v["passed"] == count, "incomplete simulation");
            Ok(SeedResult::Passed)
        }
    })
}

struct Slice<'a> {
    repo: &'a Repo,
    state: &'a mut State,
    plan: &'a Plan,
    first: u64,
    count: u64,
}

impl Slice<'_> {
    fn record(
        self,
        p: &mut Progress,
        result: Result<SeedResult>,
        mutation: Option<String>,
    ) -> Result<()> {
        assert!(!p.pending);
        assert_eq!(p.head, self.plan.base.head);
        let first = self.first;
        match (result, mutation) {
            (Err(_), Some(_)) | (Ok(SeedResult::Skipped), Some(_)) => {
                p.skipped += 1;
            }
            (Err(e), None) => {
                p.failure = Some(json!({"error":"unconfirmed_simulation","first":first}));
                save(self.repo, p)?;
                return Err(e);
            }
            (Ok(SeedResult::Skipped), None) => {
                p.skipped += 1;
            }
            (Ok(SeedResult::Passed), Some(sha)) => {
                p.escapes += 1;
                if !p.escape_shas.contains(&sha) {
                    p.escape_shas.push(sha);
                    while p.escape_shas.len() > ESCAPE_SHAS_MAX {
                        p.escape_shas.remove(0);
                    }
                }
            }
            (Ok(SeedResult::Failed(_)), Some(_)) => {
                p.kills += 1;
            }
            (Ok(outcome), None) => {
                let failure = match outcome {
                    SeedResult::Failed(v) => Some(v),
                    _ => None,
                };

                self.advance(p, failure)?;
            }
        }
        assert!(p.escape_shas.len() <= ESCAPE_SHAS_MAX);
        Ok(())
    }

    fn advance(self, p: &mut Progress, failure: Option<Value>) -> Result<()> {
        let Self {
            repo,
            state,
            plan,
            first,
            count,
        } = self;
        let runtime = plan.recipe.runtime;
        let next = failure
            .as_ref()
            .and_then(|v| v["failed"].as_u64())
            .map_or(first + count, |n| n + 1);

        assert!(next > first);
        assert!(next <= first + count);
        assert!(next > p.next);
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
                            "Deterministic simulation failed on seed {seed} \
                                within {steps} steps"
                        )),
                        evidence: None,
                    },
                });
                repo.save(state)?;
            }
        }
        p.failure = failure;

        Ok(())
    }
}

enum SeedResult {
    Passed,
    Failed(Value),
    Skipped,
}
