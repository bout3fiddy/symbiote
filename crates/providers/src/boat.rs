use crate::verdict::Probe;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::{REPLAYS, Reply, Step};
use symbiote_engine::{Plan, RUNNER, Snapshot, process};

const RESULT: &str = "SYMBIOTE_RESULT=";
const TIMEOUT_SECS: u64 = 1200;
const STARTUP_SECS: u64 = 180;
pub(crate) const RUN_SECS: u64 = TIMEOUT_SECS + STARTUP_SECS;
const OUTPUT_BYTES_MAX: usize = 256 * 1024;
const CHECK_DIAGNOSTIC_BYTES_MAX: usize = 16 * 1024;
const FAILED_TESTS_MAX: usize = 32;
const FAILED_TEST_FIELD_BYTES_MAX: usize = 256;

pub trait Sandbox {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>>;
}

pub struct Boat;

impl Sandbox for Boat {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        crate::budget::check_start()?;
        process::run(
            Command::new("boat")
                .args([
                    "run",
                    "--no-env",
                    "--no-update",
                    "--type",
                    "default",
                    "--push",
                ])
                .arg(root)
                .args([
                    "--timeout",
                    &TIMEOUT_SECS.to_string(),
                    "--",
                    "python3",
                    "-I",
                    RUNNER,
                ]),
            vec![],
            OUTPUT_BYTES_MAX,
            TIMEOUT_SECS + STARTUP_SECS,
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultSet {
    #[serde(default)]
    failure: Option<[String; 2]>,
    #[serde(default)]
    check_diagnostic: Option<String>,
    #[serde(default)]
    failed_tests: Vec<[String; 2]>,
    checks: bool,
    probes: Vec<Probe>,
    timings: Vec<symbiote_engine::Check>,
    guards: Vec<Probe>,
}

fn results(output: Vec<u8>) -> Result<ResultSet> {
    let raw = String::from_utf8(output)?;
    let mut lines = raw.lines().filter_map(|s| s.strip_prefix(RESULT));
    let line = lines.next().context("missing sandbox verdict")?;
    ensure!(lines.next().is_none(), "ambiguous sandbox result");
    serde_json::from_str(line).map_err(|_| anyhow::anyhow!("invalid sandbox result"))
}

pub fn check(
    sandbox: &mut impl Sandbox,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut symbiote_engine::Meter,
) -> Result<Reply> {
    let mut paths = vec![plan.target.clone()];
    let probe = match step {
        Step::Baseline => None,
        Step::Prove(claim) => Some(&claim.probe),
        Step::Verify(candidate) => {
            let changes = snapshot.changes(plan, candidate).context("invalid edit")?;
            paths.clear();
            for patched in changes {
                fs::write(snapshot.path().join(&patched.path), patched.contents)?;
                paths.push(patched.path);
            }
            Some(&candidate.proof.claim.probe)
        }
        _ => bail!("unsupported sandbox action"),
    };
    let existing = match step {
        Step::Prove(claim) => Some(claim),
        Step::Verify(c) => Some(&c.proof.claim),
        _ => None,
    }
    .and_then(|claim| claim.existing.as_ref().map(|file| (file, claim)));
    let mut expected = std::collections::BTreeMap::new();
    if let Some((file, claim)) = existing {
        ensure!(
            !plan.retain_regression
                && plan.context.contains(file)
                && !paths.contains(file)
                && fs::read_to_string(snapshot.path().join(file))? == claim.probe,
            "changed original test"
        );
        expected.insert(file.clone(), format!("{:x}", Sha256::digest(&claim.probe)));
    }
    for path in &paths {
        let bytes = fs::read(snapshot.path().join(path))?;
        expected.insert(path.clone(), format!("{:x}", Sha256::digest(bytes)));
    }
    let config = json!({
        "expected":expected,
        "existing":existing.map(|(file,claim)| (file,&claim.title)),
        "guards":plan.guards.iter().map(|(_,c)|&c.probe).collect::<Vec<_>>(),
        "recipe":plan.recipe,
        "suite":!matches!(step,Step::Prove(_)), "replays":REPLAYS, "probe":probe,
        "probe_path":snapshot.probe_path, "target":plan.target,
    });
    let quoted = serde_json::to_string(&config.to_string())?;
    let script = format!(
        "import json\nconfig = json.loads({quoted})\n{}",
        include_str!("runner.py")
    );
    let file = snapshot.path().join(RUNNER);
    fs::write(&file, script)?;
    let output = sandbox.run(snapshot.path());
    fs::remove_file(file)?;
    if let Step::Verify(candidate) = step {
        fs::write(snapshot.path().join(&plan.target), &snapshot.source)?;
        for peer in &snapshot.companions {
            fs::write(snapshot.path().join(&peer.path), &peer.source)?;
        }
        if plan.retain_regression {
            let last = paths.last().context("missing regression")?;
            fs::remove_file(snapshot.path().join(last))?;
        }
        ensure!(
            snapshot.patched(plan, &candidate.edit).is_some(),
            "invalid edit"
        );
    }
    let verdict = results(output?)?;
    ensure!(
        verdict
            .check_diagnostic
            .as_ref()
            .is_none_or(|s| s.len() <= CHECK_DIAGNOSTIC_BYTES_MAX),
        "oversized check diagnostic"
    );
    ensure!(
        verdict.failed_tests.len() <= FAILED_TESTS_MAX
            && verdict.failed_tests.iter().all(|[a, b]| {
                !a.is_empty()
                    && !b.is_empty()
                    && a.len() <= FAILED_TEST_FIELD_BYTES_MAX
                    && b.len() <= FAILED_TEST_FIELD_BYTES_MAX
                    && !a.chars().any(char::is_control)
                    && !b.chars().any(char::is_control)
            }),
        "invalid failed test list"
    );
    ensure!(
        verdict.timings.len() <= 24
            && verdict.timings.iter().all(|c| matches!(
                c.phase.as_str(),
                "setup" | "check" | "probe" | "guard"
            ) && c.index < 8),
        "invalid sandbox timing"
    );
    meter.checks = verdict.timings;
    let run_guards = verdict.checks && !matches!(step, Step::Prove(_));
    ensure!(
        verdict.guards.len() == if run_guards { plan.guards.len() } else { 0 },
        "incomplete guard replay"
    );
    let mut broken = None;
    let mut valid = true;
    for ((id, claim), probe) in plan.guards.iter().zip(verdict.guards) {
        use symbiote_core::Observation;
        let label = match probe.observe(plan.recipe.runtime) {
            Observation::Pass => "pass",
            Observation::Assertion(_) => {
                broken.get_or_insert(claim);
                "failed"
            }
            Observation::Other => {
                valid = false;
                "invalid"
            }
        };
        meter.guards.insert(*id, label.to_owned());
    }
    let checks = verdict.checks && valid && broken.is_none();
    if matches!(step, Step::Baseline) {
        ensure!(verdict.probes.is_empty(), "unexpected probe");
        if !checks
            && plan.recipe.runtime == symbiote_engine::Runtime::Bun
            && let Some([path, title]) = verdict.failure
            && plan.context.contains(&path)
            && (path.contains(".test.") || path.contains(".spec."))
            && !title.is_empty()
            && title.len() <= 160
            && !title.chars().any(char::is_control)
            && meter
                .checks
                .last()
                .is_some_and(|c| c.phase == "check" && c.code == 1)
            && let Ok(probe) = fs::read_to_string(snapshot.path().join(&path))
            && probe.len() <= symbiote_engine::PROBE_BYTES_MAX
            && probe.contains(&title)
        {
            return Ok(Reply::Recurrence(symbiote_core::Claim {
                title,
                probe,
                existing: Some(path),
            }));
        }
        if valid && let Some(claim) = broken {
            return Ok(Reply::Recurrence(claim.clone()));
        }
        return Ok(Reply::Baseline(checks));
    }
    let probe_output = verdict
        .probes
        .first()
        .map(Probe::diagnostic)
        .filter(|s| !s.is_empty());
    let failed_guard = broken.map(|claim| claim.title.as_str());
    if probe_output.is_some()
        || verdict.check_diagnostic.is_some()
        || !verdict.failed_tests.is_empty()
        || failed_guard.is_some()
    {
        meter.correction = Some(json!({
            "probe": probe_output,
            "check_diagnostic": verdict.check_diagnostic,
            "failed_tests": verdict.failed_tests,
            "failed_guard": failed_guard,
        }));
    }
    let probes = verdict
        .probes
        .into_iter()
        .map(|p| match existing {
            Some((_, claim)) => p.existing(&claim.title),
            None => p.observe(plan.recipe.runtime),
        })
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("wrong replay count"))?;
    if matches!(step, Step::Prove(_)) {
        ensure!(verdict.checks, "sandbox preparation failed");
        Ok(Reply::Prove(probes))
    } else {
        Ok(Reply::Verify { checks, probes })
    }
}
