use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;
use symbiote_core::{Observation, REPLAYS, Reply, Step};
use symbiote_engine::{Plan, RUNNER, Snapshot, process};

const RESULT: &str = "SYMBIOTE_RESULT=";
const TIMEOUT_SECS: u64 = 1200;
const STARTUP_SECS: u64 = 180;
const OUTPUT_BYTES_MAX: usize = 256 * 1024;

pub trait Sandbox {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>>;
}

pub struct Boat;

impl Sandbox for Boat {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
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
    checks: bool,
    probes: Vec<Probe>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    code: i32,
    output: String,
}

impl Probe {
    fn observe(self) -> Observation {
        let exact = |s| self.output.lines().filter(|line| line.trim() == s).count() == 1;
        if !exact("1 expect() calls") {
            return Observation::Other;
        }
        if self.code == 0 && exact("1 pass") && exact("0 fail") {
            return Observation::Pass;
        }
        if self.code == 1
            && exact("0 pass")
            && exact("1 fail")
            && let Some((_, body)) = self.output.split_once("error: expect(")
            && let Some((assertion, _)) = body.split_once("\n(fail)")
            && assertion.len() < 4096
        {
            return Observation::Assertion(format!("expect({}", assertion.trim_end()));
        }
        Observation::Other
    }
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
) -> Result<Reply> {
    let probe = match step {
        Step::Baseline => None,
        Step::Prove(claim) => Some(&claim.probe),
        Step::Verify(candidate) => {
            let patched = snapshot.patched(&candidate.edit).context("invalid edit")?;
            fs::write(snapshot.path().join(&plan.target), patched)?;
            Some(&candidate.proof.claim.probe)
        }
        _ => bail!("unsupported sandbox action"),
    };
    let bytes = fs::read(snapshot.path().join(&plan.target))?;
    let config = json!({
        "sha256":format!("{:x}",Sha256::digest(bytes)),
        "frozen":plan.frozen, "test_script":plan.test_script, "typecheck":plan.typecheck,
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
    let output = sandbox.run(snapshot.path())?;
    fs::remove_file(file)?;
    let verdict = results(output)?;
    if matches!(step, Step::Baseline) {
        ensure!(verdict.probes.is_empty(), "unexpected probe");
        return Ok(Reply::Baseline(verdict.checks));
    }
    let probes = verdict
        .probes
        .into_iter()
        .map(Probe::observe)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("wrong replay count"))?;
    if matches!(step, Step::Prove(_)) {
        ensure!(verdict.checks, "sandbox preparation failed");
        Ok(Reply::Prove(probes))
    } else {
        Ok(Reply::Verify {
            checks: verdict.checks,
            probes,
        })
    }
}
