use crate::{Plan, Repo, Ticket, bugs, database, learning::Advice};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{SystemTime, UNIX_EPOCH},
};
use symbiote_core::{Action, Claim, Feedback, Observation, Outcome, Reply};

pub(crate) const STAGES_MAX: usize = 24;
pub(crate) const TRACE_BYTES_MAX: usize = 512 * 1024;
pub(crate) const PROOF_BYTES_MAX: usize = 4 * 1024 * 1024;
const READ_CHARS_MAX: usize = 120;
pub const WINDOW_MAX: u64 = 4096;
const BATCH_MAX: u64 = 64;
const _: () = {
    assert!(STAGES_MAX >= 2 * symbiote_core::REPLAYS);
    assert!(PROOF_BYTES_MAX > crate::PROBE_BYTES_MAX);
    assert!(TRACE_BYTES_MAX < PROOF_BYTES_MAX);
    assert!(WINDOW_MAX <= usize::MAX as u64);
    assert!(BATCH_MAX < WINDOW_MAX);
};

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
    pub leads: Vec<(String, symbiote_core::Claim)>,
    #[serde(skip)]
    pub also: Option<Also>,
    #[serde(skip)]
    pub judge_summaries: Vec<String>,
    #[serde(skip)]
    pub fast: bool,
    #[serde(skip)]
    pub moot: Option<Arc<AtomicBool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stalled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    #[serde(skip)]
    pub verified: Option<Box<(Reply, Meter)>>,
    #[serde(skip)]
    pub reviewed: Option<Box<(Reply, Meter)>>,
    #[serde(skip)]
    pub thread: Option<(String, Value)>,
    #[serde(skip)]
    pub panel: Vec<(String, Value)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<String>,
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

impl Stage {
    pub(crate) fn pending(action: Action, started_ms: u64) -> Self {
        Self {
            action,
            started_ms,
            duration_ms: None,
            result: "pending".into(),
            meter: Meter::default(),
        }
    }

    pub(crate) fn finish(&mut self, label: &str, duration_ms: u64) {
        assert!(self.duration_ms.is_none());
        assert_ne!(label, "pending");
        assert!(!label.is_empty());
        assert!(label.len() <= 64);
        self.duration_ms = Some(duration_ms);
        self.result = label.to_owned();
    }
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Also {
    pub lens: symbiote_core::Lens,
    pub found: bool,
    pub covered: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knobs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial: Option<symbiote_core::knobs::Turn>,
    pub cached: bool,
    pub advice: Option<Advice>,
    pub companions: Vec<String>,
    pub changed: Vec<String>,
    pub title: Option<String>,
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub also: Option<Also>,
    pub stages: Vec<Stage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_attempts: Vec<Stage>,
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
    assert!(!target.is_empty());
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
    if error.is::<crate::StreamFailure>() {
        return "silent_stream".to_string();
    }
    let s = format!("{error:#}").to_lowercase();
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

impl Meter {
    pub fn discard(&mut self, spent: Meter) {
        let review = spent.reviewed.map_or_else(Vec::new, |done| done.1.calls);
        for mut call in spent.calls.into_iter().chain(review) {
            call.reason = Some("discarded".into());
            self.calls.push(call);
        }
    }

    pub fn note_read(&mut self, found: &Value) {
        let Some(call) = self.calls.last_mut() else {
            return;
        };
        let label = match (&found["path"], &found["query"]) {
            (Value::String(path), _) => format!("{path}@{}", found["next_byte"]),
            (_, Value::String(query)) => format!("?{query}"),
            _ => format!("!{}", found["code"]),
        };
        assert!(label.len() > 1);
        call.reads
            .push(label.chars().take(READ_CHARS_MAX).collect());
    }

    pub(crate) fn nano_usd(&self) -> u64 {
        let bills = match &self.calls[..] {
            [] => std::slice::from_ref(self),
            calls => calls,
        };
        assert!(!bills.is_empty());
        assert!(bills.iter().all(|bill| bill.calls.is_empty()));
        let billed = bills.iter().filter_map(|bill| bill.estimated_nano_usd);
        billed.fold(0, u64::saturating_add)
    }

    fn valid_usage(&self) -> bool {
        self.cached_tokens
            .is_none_or(|n| self.input_tokens.is_some_and(|input| n <= input))
            && self.estimated_nano_usd.is_none_or(|n| {
                n <= 2_000_000_000_000
                    && self.output_tokens.is_some()
                    && self.input_tokens.is_some()
            })
            && self
                .reported_usd
                .is_none_or(|v| v.is_finite() && (0.0..=1e6).contains(&v))
    }

    pub(crate) fn clean_suite(&self) -> bool {
        let suite = self.checks.iter().filter(|c| c.phase == "check");
        let clean = symbiote_core::clean_suite(self.differential_pass, suite.map(|c| c.code))
            && self.checks.iter().all(|c| c.code == 0)
            && self.guards.values().all(|r| r == "pass");
        if clean {
            assert!(!self.differential_pass);
            assert!(self.checks.iter().any(|c| c.phase == "check"));
        }
        clean
    }
}

impl Trace {
    pub(crate) fn nano_usd(&self) -> u64 {
        assert!(self.stages.len() <= STAGES_MAX);
        assert!(self.prior_attempts.len() <= STAGES_MAX);
        let stages = self.stages.iter().chain(&self.prior_attempts);
        let spent = stages.map(|stage| stage.meter.nano_usd());
        spent.fold(0, u64::saturating_add)
    }

    pub(crate) fn approval(&self) -> Option<Meter> {
        let vote = |meter: &Meter| Meter {
            model: meter.model.clone(),
            reason: meter.reason.clone(),
            summary: meter.summary.clone(),
            ..Meter::default()
        };
        let judged = |s: &&Stage| s.action == Action::Judge && s.result == "approved";
        let judge = &self.stages.iter().rfind(judged)?.meter;
        let approved = |call: &&Meter| call.reason.as_deref() == Some("approved");
        let calls: Vec<_> = judge.calls.iter().filter(approved).map(vote).collect();
        assert!(calls.len() <= judge.calls.len());
        assert!(calls.iter().all(|call| call.estimated_nano_usd.is_none()));
        (!calls.is_empty()).then(|| Meter {
            calls,
            ..vote(judge)
        })
    }

    pub(crate) fn objections(&self) -> impl Iterator<Item = &String> {
        assert!(self.stages.len() <= STAGES_MAX);
        assert!(self.fingerprint.is_some());
        self.stages
            .iter()
            .filter(|s| s.action != Action::Judge && s.result != "approved")
            .filter_map(|s| s.meter.summary.as_ref())
    }

    pub(crate) fn rebase_resolved(&self) -> Result<()> {
        ensure!(
            self.prior_attempts
                .last()
                .is_none_or(|s| s.duration_ms.is_some()
                    && !matches!(s.result.as_str(), "unknown" | "pending")),
            "interrupted rebase needs reconciliation"
        );
        Ok(())
    }

    pub(crate) fn begin_rebase_stage(&mut self, action: Action, started_ms: u64) -> Result<()> {
        self.rebase_resolved()?;
        self.prior_attempts.pop_if(|last| {
            matches!(last.result.as_str(), "error" | "interrupted") && last.meter.calls.is_empty()
        });
        ensure!(
            self.prior_attempts.len() < STAGES_MAX,
            "rebase history full"
        );
        assert!(matches!(
            action,
            Action::Prove | Action::Verify | Action::Review
        ));
        let stage = Stage::pending(action, started_ms);
        assert!(stage.duration_ms.is_none());
        assert_eq!(stage.result, "pending");
        self.prior_attempts.push(stage);
        assert!(self.prior_attempts.len() <= STAGES_MAX);
        Ok(())
    }

    pub(crate) fn final_verification(&self) -> Option<&Stage> {
        let through_publication = self
            .stages
            .iter()
            .take_while(|s| s.action != Action::Publish);
        through_publication
            .filter(|s| s.action == Action::Verify)
            .last()
    }
    pub(crate) fn clean_suite(&self) -> bool {
        let Some(stage) = self.final_verification() else {
            return false;
        };
        stage.result == "passed"
            && stage.duration_ms.is_some()
            && stage.meter.replays.len() == symbiote_core::REPLAYS
            && stage.meter.replays.iter().all(|r| r == "pass")
            && stage.meter.clean_suite()
    }

    pub(crate) fn last_word(&self) -> Option<&String> {
        let mut said = self.stages.iter().map(|stage| stage.meter.summary.as_ref());
        said.rfind(Option::is_some)
            .flatten()
            .or(self.covered.as_ref())
    }

    pub(crate) fn rule_id(&self) -> Option<&String> {
        self.stages
            .iter()
            .rev()
            .find(|s| s.action == Action::Review && s.result == "approved")?
            .meter
            .rule_id
            .as_ref()
    }

    pub(crate) fn notes(&self) -> impl Iterator<Item = (symbiote_core::Lens, &String)> {
        let own = self
            .covered
            .iter()
            .map(|note| (self.lens.unwrap_or_default(), note));
        let also = self
            .also
            .iter()
            .filter_map(|also| Some((also.lens, also.covered.as_ref()?)));
        own.chain(also)
    }

    pub(crate) fn verdict(&self) -> Option<Outcome> {
        match self.feedback {
            Some(Feedback::FalsePositive) => Some(Outcome::Refuted),
            _ => self.outcome,
        }
    }

    pub(crate) fn is_reproduced(&self) -> bool {
        assert!(self.stages.len() <= STAGES_MAX);
        let mut stages = self.stages.iter();
        stages.any(|s| s.action == Action::Prove && s.result == "reproduced")
    }

    pub(crate) fn finder(&self) -> Option<&String> {
        assert!(self.stages.len() <= STAGES_MAX);
        let mut stages = self.stages.iter();
        let hunt = stages.rfind(|s| s.action == Action::Hunt && s.result == "found")?;
        assert!(self.fingerprint.is_some());
        hunt.meter.model.as_ref()
    }

    pub(crate) fn searchers(&self) -> impl Iterator<Item = &String> {
        assert!(self.stages.len() <= STAGES_MAX);
        let stages = self.stages.iter();
        let searches = stages.filter(|s| matches!(s.action, Action::Discover | Action::Hunt));
        searches.filter_map(|s| s.meter.model.as_ref())
    }

    pub(crate) fn validate(&self, id: u64) -> Result<()> {
        ensure!(
            id != 0 && self.run.id == id && self.version == 1,
            "wrong trace id or version"
        );
        ensure!(
            self.stages.len() <= STAGES_MAX
                && self.prior_attempts.len() <= STAGES_MAX
                && self.changed.len() <= crate::learning::FILES_PER_REPAIR + 1
                && self.companions.len() < crate::learning::FILES_PER_REPAIR
                && self.notes().all(|(_, note)| note.len() <= 2400),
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
        ensure!(
            self.prior_attempts
                .iter()
                .all(|s| matches!(s.action, Action::Prove | Action::Verify | Action::Review)),
            "invalid rebase stage"
        );
        for attempts in [&self.stages, &self.prior_attempts] {
            ensure!(
                attempts
                    .iter()
                    .rev()
                    .skip(1)
                    .all(|s| s.duration_ms.is_some()),
                "unresolved prior stage"
            );
        }
        for s in self.stages.iter().chain(&self.prior_attempts) {
            ensure!(
                s.meter.calls.len() <= 256
                    && s.meter
                        .calls
                        .iter()
                        .all(|m| m.calls.is_empty() && m.valid_usage())
                    && s.meter.checks.len() <= 48
                    && s.meter.replays.len() <= symbiote_core::REPLAYS
                    && s.meter.guards.len() <= crate::learning::GUARDS_MAX
                    && s.meter.valid_usage()
                    && s.result.len() <= 64
                    && s.meter.summary.as_ref().is_none_or(|v| v.len() <= 4800),
                "invalid stage"
            );
        }
        Ok(())
    }

    fn new(run: &Ticket) -> Result<Self> {
        assert!(run.id > 0);
        assert!(run.proposal.is_none());
        Ok(Self {
            version: 1,
            harness_epoch: symbiote_core::HARNESS_EPOCH,
            run: run.clone(),
            started_ms: now()?,
            finished_ms: None,
            runtime: None,
            lens: None,
            knobs: None,
            trial: None,
            cached: false,
            companions: vec![],
            changed: vec![],
            advice: None,
            title: None,
            fingerprint: None,
            covered: None,
            also: None,
            stages: vec![],
            prior_attempts: vec![],
            outcome: None,
            feedback: None,
            seal: None,
            delivery: None,
        })
    }

    fn close(&mut self, result: &str) -> Result<()> {
        if let Some(last) = self.stages.last_mut().filter(|s| s.duration_ms.is_none()) {
            last.finish(result, now()?.saturating_sub(last.started_ms));
        }
        assert!(self.stages.iter().all(|s| s.duration_ms.is_some()));
        Ok(())
    }

    pub(crate) fn planned(&mut self, ticket: &Ticket, plan: &Plan, cached: bool) {
        assert_eq!(self.run.id, ticket.id);
        assert_eq!(plan.base, ticket.base);
        assert_eq!(plan.target, ticket.target);
        self.run = ticket.clone();
        self.runtime = Some(plan.recipe.runtime);
        self.lens = Some(plan.lens);
        self.knobs = Some(json!(plan.knobs));
        self.trial = plan.turn.clone();
        self.advice = Some(plan.advice.clone());
        self.cached = cached;
        self.companions = plan.companions.iter().map(|f| f.path.clone()).collect();
        assert!(self.companions.len() < plan.max_files);
        assert!(!self.companions.contains(&self.run.target));
    }

    fn edited_paths(&mut self, edit: &symbiote_core::Edit) {
        self.changed.clear();
        for change in &edit.edits {
            if !self.changed.contains(&change.path) {
                self.changed.push(change.path.clone());
            }
        }
        assert!(self.changed.len() <= edit.edits.len());
        assert!(self.changed.len() <= crate::learning::FILES_PER_REPAIR);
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
            Reply::Locate(Some(_)) => "located",
            Reply::Hunt(None) | Reply::Locate(None) => "no_finding",
            Reply::KnownFinding | Reply::JudgeDuplicate => "duplicate",
            Reply::InvalidProbe => "invalid_probe",
            Reply::Baseline(true) => "passed",
            Reply::Baseline(false) => "failed",
            Reply::Judge(true) | Reply::Review(true) => "approved",
            Reply::Judge(false) | Reply::Review(false) => "rejected",
            Reply::Repair(None) => "no_valid_edit",
            Reply::Repair(Some(edit)) => {
                self.edited_paths(edit);
                "proposed"
            }
            Reply::Prove(probes) => {
                meter.replays = probes.iter().map(observation).collect();
                assert_eq!(meter.replays.len(), symbiote_core::REPLAYS);
                match symbiote_core::reproduced(probes) {
                    Some(_) => "reproduced",
                    _ if probes.iter().all(|p| matches!(p, Observation::Pass)) => "did_not_fail",
                    _ if probes.iter().any(|p| matches!(p, Observation::Other)) => "invalid_probe",
                    _ => "inconsistent",
                }
            }
            Reply::Verify { checks, probes } => {
                meter.replays = probes.iter().map(observation).collect();
                assert_eq!(meter.replays.len(), symbiote_core::REPLAYS);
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

#[derive(Deserialize)]
pub(crate) struct Evidence {
    pub(crate) claim: Claim,
    #[serde(default)]
    pub(crate) judge_reasons: Vec<String>,
}

impl Repo {
    pub(crate) fn evidence(&self, id: u64) -> Result<Option<Evidence>> {
        assert!(id > 0);
        let sql = "SELECT coalesce(proof -> '$.candidate.proof', proof -> '$.proof', proof)
            FROM run WHERE id = ?1 AND proof IS NOT NULL";
        Ok(self.read(sql, [id])?.pop())
    }

    pub(crate) fn trace(&self, id: u64) -> Result<Option<Trace>> {
        let sql = "SELECT record FROM trace WHERE id = ?1";
        let trace = self.read::<Trace>(sql, [id])?.pop();
        trace.iter().try_for_each(|run| run.validate(id))?;
        Ok(trace)
    }

    pub(crate) fn traces(&self, last: u64) -> Result<Vec<Trace>> {
        ensure!((1..=WINDOW_MAX).contains(&last), "invalid window");
        let sql = "SELECT record FROM trace
            WHERE id > (SELECT record ->> '$.sequence' FROM state) - ?1 ORDER BY id DESC";
        let traces = self.read::<Trace>(sql, [last])?;
        for run in &traces {
            run.validate(run.run.id)?;
        }
        assert!(traces.windows(2).all(|w| w[0].run.id > w[1].run.id));
        Ok(traces)
    }

    pub fn written(&self, since: u64) -> Result<Vec<(u64, Value, Value)>> {
        let sql = "SELECT json_array(written, json(record), json(proof)) FROM trace
            WHERE written > ?1 ORDER BY written LIMIT ?2";
        let runs = self.read::<(u64, Value, Value)>(sql, [since, BATCH_MAX])?;
        assert!(runs.len() as u64 <= BATCH_MAX);
        assert!(runs.iter().all(|(written, ..)| *written > since));
        Ok(runs)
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
        let previous = trace.prior_attempts.len();
        let stages = trace.stages.len();
        f(&mut trace)?;
        assert_eq!(run.id, trace.run.id);
        assert!(trace.stages.len() >= stages);
        assert!(trace.prior_attempts.len() >= previous);
        trace.validate(run.id)?;
        let record = database::record(&trace, TRACE_BYTES_MAX)?;
        self.change(|db| {
            db.execute("INSERT INTO trace (record) VALUES (?1)", [record])?;
            match trace.run.bug {
                Some(bug) if trace.outcome.is_some() => bugs::settle(db, bug),
                _ => Ok(()),
            }
        })
    }

    pub(crate) fn prove(&self, id: u64, proof: &Value) -> Result<()> {
        assert!(id > 0);
        assert_eq!(proof["run"]["id"], id);
        let record = database::record(proof, PROOF_BYTES_MAX)?;
        let saved = self.write("UPDATE run SET proof = ?2 WHERE id = ?1", (id, record))?;
        ensure!(saved == 1, "proof without a run");
        Ok(())
    }

    pub(crate) fn close_recheck(&self, id: u64) -> Result<()> {
        assert!(id > 0);
        let trace = self.trace(id)?.context("missing trace")?;
        let last = trace.prior_attempts.last();
        if last.is_none_or(|stage| stage.duration_ms.is_some()) {
            return Ok(());
        }
        self.update_trace(&trace.run, |t| {
            let last = t.prior_attempts.last_mut().context("missing re-check")?;
            assert_eq!(last.result, "pending");
            last.finish("interrupted", now()?.saturating_sub(last.started_ms));
            t.rebase_resolved()
        })
    }

    pub(crate) fn dispatch(&self, run: &Ticket, action: Action) -> Result<()> {
        self.update_trace(run, |trace| {
            trace.close("completed")?;
            trace.run = run.clone();
            trace.outcome = None;
            trace.finished_ms = None;
            assert!(trace.stages.iter().all(|s| s.duration_ms.is_some()));
            assert!(trace.finished_ms.is_none());
            assert!(trace.outcome.is_none());
            trace.stages.push(Stage::pending(action, now()?));
            assert_eq!(
                trace
                    .stages
                    .iter()
                    .filter(|s| s.duration_ms.is_none())
                    .count(),
                1
            );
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
            ensure!(
                trace.stages.last().is_some_and(|s| s.duration_ms.is_none()),
                "missing pending stage"
            );
            let label = match reply {
                Ok(Some(r)) => trace.reply(r, &mut meter),
                Ok(None) => "completed",
                Err(e) => {
                    meter.reason = Some(category(e));
                    "error"
                }
            };
            trace.close(label)?;
            let last = trace.stages.last_mut().context("missing dispatch")?;
            assert_eq!(last.result, label);
            assert!(last.duration_ms.is_some());
            last.duration_ms = meter.duration_ms.or(last.duration_ms);
            last.meter = meter;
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
            assert!(trace.stages.iter().all(|s| s.duration_ms.is_some()));
            assert_eq!(trace.finished_ms.is_some(), trace.outcome.is_some());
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
            assert!(t.outcome.is_some());
            assert!(t.fingerprint.is_some());
            Ok(())
        })?;
        self.trace(id)?.context("missing updated run")
    }

    pub fn inspect(&self, id: u64, evidence: bool) -> Result<Value> {
        let trace = self.trace(id)?.context("unknown run")?;
        let mut result = json!(trace);
        assert_eq!(result["run"]["id"], id);
        assert!(result.get("evidence").is_none());
        if evidence {
            let sql = "SELECT proof FROM run WHERE id = ?1 AND proof IS NOT NULL";
            result["evidence"] = self.read::<Value>(sql, [id])?.pop().into();
        }
        Ok(result)
    }
}
