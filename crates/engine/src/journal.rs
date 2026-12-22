use crate::{
    Plan, Repo, Ticket,
    learning::{Advice, bounded},
    state::atomic,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use symbiote_core::{Action, Feedback, Observation, Outcome, Reply};

const STAGES_MAX: usize = 24;
const TRACE_BYTES_MAX: usize = 512 * 1024;
const PROOF_BYTES_MAX: usize = 4 * 1024 * 1024;
pub const WINDOW_MAX: u64 = 4096;

#[derive(Default, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Meter {
    #[serde(skip)]
    pub correction: Option<Value>,
    #[serde(skip)]
    pub exclude_models: Vec<String>,
    #[serde(skip)]
    pub baseline_before: Option<Vec<[String; 2]>>,
    #[serde(skip)]
    pub baseline_observed: Option<(Vec<[String; 2]>, bool)>,
    #[serde(skip)]
    pub covered: Option<String>,
    #[serde(skip)]
    pub judge_summaries: Vec<String>,
    #[serde(skip)]
    pub mutant_warning: Option<String>,
    #[serde(skip)]
    pub fast_rebase: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub differential_pass: bool,
    pub model: Option<String>,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_nano_usd: Option<u64>,
    pub reported_usd: Option<f64>,
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Meter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    pub checks: Vec<Check>,
    pub replays: Vec<String>,
    #[serde(default)]
    pub guards: std::collections::BTreeMap<u64, String>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub phase: String,
    pub index: usize,
    pub code: i32,
    pub duration_ms: u64,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub action: Action,
    pub started_ms: u64,
    pub duration_ms: Option<u64>,
    pub result: String,
    pub meter: Meter,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub version: u8,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub harness_epoch: u32,
    pub run: Ticket,
    pub started_ms: u64,
    pub finished_ms: Option<u64>,
    pub runtime: Option<crate::Runtime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<symbiote_core::Lens>,
    pub cached: bool,
    pub advice: Option<Advice>,
    pub companions: Vec<String>,
    pub changed: Vec<String>,
    pub title: Option<String>,
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered: Option<String>,
    pub stages: Vec<Stage>,
    pub outcome: Option<Outcome>,
    pub feedback: Option<Feedback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::acceptance::Receipt>,
}

pub fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

pub(crate) fn fingerprint(target: &str, probe: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{}\0{}", target, probe.trim()))
    )
}

pub(crate) fn claim_fingerprint(
    target: &str,
    probe: &str,
    existing: Option<&str>,
    title: &str,
) -> String {
    match existing {
        Some(file) => format!(
            "{:x}",
            Sha256::digest(format!("{target}\0{file}\0{title}\0{}", probe.trim()))
        ),
        None => fingerprint(target, probe),
    }
}

fn observation(v: &Observation) -> String {
    match v {
        Observation::Assertion(s) => format!("assertion:{:x}", Sha256::digest(s)),
        Observation::Pass => "pass".into(),
        Observation::Other => "invalid".into(),
    }
}

pub(crate) fn category(error: &anyhow::Error) -> String {
    let s = format!("{error:#}").to_lowercase();
    if s.contains("incomplete boundless stream") || s.contains("boundless stream error") {
        return "silent_stream".to_string();
    }
    for word in [
        "http 429",
        "provider budget paused",
        "http 400",
        "http 401",
        "http 403",
        "http 5",
        "timed out",
        "timeout",
        "transport",
        "incomplete inference",
        "invalid vote",
        "missing model output",
        "invalid context slot",
        "invalid page offset",
        "repeated page",
        "repeated search",
        "invalid search query",
        "invalid tool arguments",
        "unknown tool",
        "unreadable context",
        "context full",
        "invalid finding",
        "invalid title",
        "unresolved panel",
        "missing probe",
        "invalid probe",
        "invalid claim",
        "invalid sandbox",
        "expected json",
        "missing sandbox",
        "preparation failed",
        "base changed",
        "dirty",
        "remote branch",
        "invalid edit",
        "exited",
        "interrupted",
    ] {
        if s.contains(word) {
            return word.replace(' ', "_");
        }
    }
    "operation_failed".to_string()
}

impl Trace {
    pub(crate) fn rule_id(&self) -> Option<&String> {
        self.stages
            .iter()
            .rev()
            .find(|s| s.action == Action::Review && s.result == "approved")?
            .meter
            .rule_id
            .as_ref()
    }

    fn validate(&self, id: u64) -> Result<()> {
        ensure!(
            id != 0 && self.run.id == id && self.version == 1,
            "wrong trace id or version"
        );
        ensure!(
            self.stages.len() <= STAGES_MAX
                && self.changed.len() <= crate::learning::FILES_PER_REPAIR + 1
                && self.companions.len() < crate::learning::FILES_PER_REPAIR
                && self.covered.as_ref().is_none_or(|c| c.len() <= 2400),
            "bad run limits"
        );
        ensure!(
            self.outcome.is_some() == self.finished_ms.is_some(),
            "inconsistent trace"
        );
        ensure!(
            self.run.base.head.bytes().all(|b| b.is_ascii_hexdigit())
                && matches!(self.run.base.head.len(), 40 | 64),
            "invalid trace base"
        );
        for s in &self.stages {
            ensure!(
                s.meter.calls.len() <= 256
                    && s.meter.calls.iter().all(|m| m.calls.is_empty())
                    && s.meter.checks.len() <= 48
                    && s.meter.replays.len() <= 3
                    && s.meter.guards.len() <= crate::learning::GUARDS_MAX
                    && s.meter
                        .cached_tokens
                        .is_none_or(|n| s.meter.input_tokens.is_some_and(|input| n <= input))
                    && s.meter
                        .estimated_nano_usd
                        .is_none_or(|n| n <= 2_000_000_000_000
                            && s.meter.output_tokens.is_some()
                            && s.meter.input_tokens.is_some())
                    && s.result.len() <= 64
                    && s.meter.summary.as_ref().is_none_or(|v| v.len() <= 2400)
                    && s.meter
                        .reported_usd
                        .is_none_or(|v| v.is_finite() && (0.0..=1e6).contains(&v)),
                "invalid stage"
            );
        }
        Ok(())
    }

    fn new(run: &Ticket) -> Result<Self> {
        Ok(Self {
            version: 1,
            harness_epoch: symbiote_core::HARNESS_EPOCH,
            run: run.clone(),
            started_ms: now()?,
            finished_ms: None,
            runtime: None,
            lens: None,
            cached: false,
            companions: vec![],
            changed: vec![],
            advice: None,
            title: None,
            fingerprint: None,
            covered: None,
            stages: vec![],
            outcome: None,
            feedback: None,
            seal: None,
            delivery: None,
        })
    }

    fn close(&mut self, result: &str) -> Result<()> {
        if let Some(last) = self.stages.last_mut().filter(|s| s.duration_ms.is_none()) {
            last.duration_ms = Some(now()?.saturating_sub(last.started_ms));
            last.result = result.to_owned();
        }
        Ok(())
    }

    pub(crate) fn planned(&mut self, ticket: &Ticket, plan: &Plan, cached: bool) {
        self.run = ticket.clone();
        self.runtime = Some(plan.recipe.runtime);
        self.lens = Some(plan.lens);
        self.advice = Some(plan.advice.clone());
        self.cached = cached;
        self.companions = plan.companions.iter().map(|f| f.path.clone()).collect();
    }

    pub(crate) fn reply(&mut self, reply: &Reply, meter: &mut Meter) -> &'static str {
        if let Some(note) = meter.covered.take() {
            self.covered = Some(note);
        }
        match reply {
            Reply::Hunt(Some(c)) | Reply::Recurrence(c) => {
                self.title = Some(c.title.clone());
                self.fingerprint = Some(claim_fingerprint(
                    &self.run.target,
                    &c.probe,
                    c.existing.as_deref(),
                    &c.title,
                ));
                if c.existing.is_some() {
                    "existing_test"
                } else if matches!(reply, Reply::Recurrence(_)) {
                    "recurrence"
                } else {
                    "found"
                }
            }
            Reply::Hunt(None) => "no_finding",
            Reply::KnownFinding | Reply::JudgeDuplicate => "duplicate",
            Reply::Baseline(true) => "passed",
            Reply::Baseline(false) => "failed",
            Reply::Judge(true) | Reply::Review(true) => "approved",
            Reply::Judge(false) | Reply::Review(false) => "rejected",
            Reply::Repair(None) => "no_valid_edit",
            Reply::Repair(Some(edit)) => {
                self.changed.clear();
                if !edit.before.is_empty() || !edit.after.is_empty() {
                    self.changed.push(self.run.target.clone());
                }
                for e in &edit.companions {
                    if let Some(p) = self.companions.get(e.slot.wrapping_sub(1))
                        && !self.changed.contains(p)
                    {
                        self.changed.push(p.clone());
                    }
                }
                "proposed"
            }
            Reply::Prove(probes) => {
                meter.replays = probes.iter().map(observation).collect();
                match &probes[0] {
                    Observation::Assertion(f)
                        if !f.is_empty() && probes.iter().all(|p| p == &probes[0]) =>
                    {
                        "reproduced"
                    }
                    _ if probes.iter().all(|p| matches!(p, Observation::Pass)) => "did_not_fail",
                    _ if probes.iter().any(|p| matches!(p, Observation::Other)) => "invalid_probe",
                    _ => "inconsistent",
                }
            }
            Reply::Verify { checks, probes } => {
                meter.replays = probes.iter().map(observation).collect();
                if !checks {
                    "checks_failed"
                } else if probes.iter().all(|p| matches!(p, Observation::Pass)) {
                    "passed"
                } else {
                    "probe_failed"
                }
            }
        }
    }
}

impl Repo {
    pub(crate) fn trace(&self, id: u64) -> Result<Option<Trace>> {
        let path = self.state_dir.join("runs").join(format!("{id}.json"));
        if !path.try_exists()? {
            return Ok(None);
        }
        let trace: Trace = serde_json::from_slice(&bounded(&path, TRACE_BYTES_MAX)?)?;
        trace.validate(id)?;
        Ok(Some(trace))
    }

    pub(crate) fn traces(&self, last: u64) -> Result<Vec<Trace>> {
        ensure!((1..=WINDOW_MAX).contains(&last), "invalid window");
        let end = self.state()?.sequence;
        let mut traces = Vec::new();
        for id in (1..=end).rev().take(last as usize) {
            if let Some(t) = self.trace(id)? {
                traces.push(t)
            }
        }
        Ok(traces)
    }

    pub(crate) fn update_trace(
        &self,
        run: &Ticket,
        f: impl FnOnce(&mut Trace) -> Result<()>,
    ) -> Result<()> {
        let mut trace = match self.trace(run.id)? {
            Some(t) => t,
            None => Trace::new(run)?,
        };
        f(&mut trace)?;
        trace.validate(run.id)?;
        let bytes = serde_json::to_vec(&trace)?;
        ensure!(bytes.len() <= TRACE_BYTES_MAX, "trace too large");
        let dir = self.state_dir.join("runs");
        std::fs::create_dir_all(&dir)?;
        atomic(&dir, &format!("{}.json", run.id), &bytes)
    }

    pub(crate) fn dispatch(&self, run: &Ticket, action: Action) -> Result<()> {
        self.update_trace(run, |trace| {
            trace.close("completed")?;
            trace.run = run.clone();
            trace.outcome = None;
            trace.finished_ms = None;
            trace.stages.push(Stage {
                action,
                started_ms: now()?,
                duration_ms: None,
                result: "pending".into(),
                meter: Meter::default(),
            });
            Ok(())
        })
    }

    pub(crate) fn measured(
        &self,
        run: &Ticket,
        mut meter: Meter,
        reply: Result<Option<&Reply>, &anyhow::Error>,
    ) -> Result<()> {
        self.update_trace(run, |trace| {
            let label = match reply {
                Ok(Some(r)) => trace.reply(r, &mut meter),
                Ok(None) => "completed",
                Err(e) => {
                    meter.reason = Some(category(e));
                    "error"
                }
            };
            trace.close(label)?;
            trace.stages.last_mut().context("missing dispatch")?.meter = meter;
            Ok(())
        })
    }

    pub(crate) fn complete(&self, run: &Ticket, outcome: Outcome, reconciled: bool) -> Result<()> {
        self.update_trace(run, |trace| {
            trace.close(if reconciled {
                "reconciled"
            } else {
                "completed"
            })?;
            trace.run = run.clone();
            trace.outcome = Some(outcome);
            trace.finished_ms = Some(now()?);
            Ok(())
        })
    }

    pub fn feedback(&self, id: u64, feedback: Feedback) -> Result<Trace> {
        let _guard = self.lock()?;
        self.state()?.idle()?;
        let t = self.trace(id)?.context("unknown run")?;
        ensure!(
            t.outcome.is_some() && t.fingerprint.is_some(),
            "no finding for feedback"
        );
        ensure!(
            feedback != Feedback::Regressed || t.outcome == Some(Outcome::Landed),
            "regressed requires landed repair"
        );
        self.update_trace(&t.run, |t| {
            t.feedback = Some(feedback);
            Ok(())
        })?;
        self.trace(id)?.context("missing updated run")
    }

    pub fn inspect(&self, id: u64, evidence: bool) -> Result<Value> {
        let trace = self.trace(id)?.context("unknown run")?;
        let mut result = json!(trace);
        if evidence {
            let path = self.state_dir.join(format!("proof-{id}.json"));
            result["evidence"] = if path.try_exists()? {
                serde_json::from_slice(&bounded(&path, PROOF_BYTES_MAX)?)?
            } else {
                Value::Null
            };
        }
        Ok(result)
    }
}
