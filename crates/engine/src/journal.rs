use crate::database::{self, Reader, Saving, rows};
use crate::{Plan, Repo, Sheet, Ticket, bugs, learning::Advice, line};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};
use symbiote_core::knobs::Effort;
use symbiote_core::pile::LISTED_MAX;
use symbiote_core::{Action, Claim, Feedback, Observation, Outcome, Reply, Verdict, clipped};

pub const STALE: &str = "stale";
pub(crate) const ATTEMPTS_MAX: usize = 32;
pub(crate) const STAGES_MAX: usize = 8 + 3 * (symbiote_core::REPAIRS_MAX as usize + LISTED_MAX);
pub(crate) const TRACE_BYTES_MAX: usize = 3 * 1024 * 1024;
pub(crate) const PROOF_BYTES_MAX: usize = 4 * 1024 * 1024;
pub const WINDOW_MAX: u64 = 4096;
const BATCH_MAX: u64 = 64;
const READS_BYTES_MAX: usize = 12 * 1024;
const _: () = {
    assert!(STAGES_MAX >= ATTEMPTS_MAX);
    assert!((STAGES_MAX + ATTEMPTS_MAX) * READS_BYTES_MAX <= TRACE_BYTES_MAX / 2);
    assert!(PROOF_BYTES_MAX > crate::PROBE_BYTES_MAX);
    assert!(TRACE_BYTES_MAX < PROOF_BYTES_MAX);
    assert!(WINDOW_MAX as usize <= symbiote_core::economy::EPISODES_MAX);
    assert!(BATCH_MAX < WINDOW_MAX);
};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct WayReport {
    pub bug: u64,
    pub shown: bool,
    pub open: Vec<usize>,
}

#[derive(Clone, Default, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Meter {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub way_reports: Vec<WayReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<symbiote_core::Severity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned: Option<Effort>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared_cost: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_hunt: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub differential_pass: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<Box<crate::acceptance::Verified>>,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead_of: Option<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_votes: Vec<(u64, Option<bool>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_severities: Vec<(u64, symbiote_core::Severity)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    pub checks: Vec<Check>,
    pub replays: Vec<String>,
    #[serde(default)]
    pub guards: std::collections::BTreeMap<u64, String>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub phase: String,
    pub index: usize,
    pub code: i32,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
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

#[derive(Serialize, Deserialize)]
pub(crate) struct Draw {
    pub(crate) started_ms: u64,
    pub(crate) drawn: u64,
    pub(crate) bugs: Vec<u64>,
    pub(crate) by_chance: bool,
    pub(crate) probability: f64,
}

impl Stage {
    pub(crate) fn retain_share(&mut self, shares: usize, count: usize) {
        assert!(shares < count);
        assert!(count > 1);
        let own = |all: u64| all - all / count as u64 * shares as u64;
        if self.action != Action::Publish {
            self.duration_ms = self.duration_ms.map(own);
        }
        for bill in self.meter.bills_mut() {
            if bill.estimated_nano_usd.is_some() {
                bill.shared_cost |= shares > 0 && bill.request.is_some();
            }
            bill.allocate(own);
        }
    }

    pub(crate) fn is_refusal(&self) -> bool {
        assert!(!self.result.is_empty());
        self.action == Action::Review && self.result == "rejected"
    }

    pub(crate) fn pending(action: Action, started_ms: u64) -> Self {
        assert!(started_ms > 0);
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

    pub(crate) fn is_done(&self) -> bool {
        !matches!(&*self.result, "error" | "interrupted" | "pending")
    }

    fn measure(&mut self, label: &str, mut meter: Meter) -> Result<()> {
        assert!(self.meter.is_idle());
        assert!(meter.calls.iter().all(|call| call.calls.is_empty()));
        ensure!(self.duration_ms.is_none(), "this stage has ended");
        self.finish(label, now()?.saturating_sub(self.started_ms));
        let mut left = READS_BYTES_MAX;
        let mut seen = BTreeSet::new();
        for call in &mut meter.calls {
            call.reads.retain(|path| {
                let bytes = path.len() + 3;
                if bytes > left || !seen.insert(path.clone()) {
                    return false;
                }
                left -= bytes;
                true
            });
        }
        self.meter = meter;
        assert!(self.duration_ms.is_some());
        Ok(())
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flaky: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<symbiote_core::pile::Left>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pile: Option<symbiote_core::pile::PileKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) departed: Vec<crate::round::head::Departure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) landed_under: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) proof_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tested_on: Option<String>,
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
    assert!(!target.is_empty());
    match existing {
        Some(file) => format!(
            "{:x}",
            Sha256::digest(format!("{target}\0{file}\0{title}\0{}", probe.trim()))
        ),
        None => fingerprint(target, probe),
    }
}

fn observations(probes: &[Observation; symbiote_core::REPLAYS]) -> Vec<String> {
    let mut heard = Vec::new();
    for probe in probes {
        heard.push(match probe {
            Observation::Assertion(s) => format!("assertion:{:x}", Sha256::digest(s)),
            Observation::Pass => "pass".into(),
            Observation::TimedOut => "timed_out".into(),
            Observation::Other => "invalid".into(),
        });
        if *probe == Observation::TimedOut {
            break;
        }
    }
    assert!(!heard.is_empty());
    assert!(heard.len() <= symbiote_core::REPLAYS);
    heard
}

pub(crate) fn category(error: &anyhow::Error) -> String {
    if error.is::<crate::Young>() {
        return "release_age".to_string();
    }
    if error.is::<crate::StreamFailure>() {
        return "silent_stream".to_string();
    }
    if let Some(fault) = error.downcast_ref::<crate::Unavailable>() {
        return fault.0.to_string();
    }
    let s = format!("{error:#}").to_lowercase();
    for word in [
        "broken base",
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
        "invalid row",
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
    pub fn mark_vote(&mut self, vote: Option<bool>) {
        assert!(self.calls.is_empty());
        assert!(self.model.is_some());
        let word = match vote {
            Some(true) => "approved",
            Some(false) => "rejected",
            None => "not_asked",
        };
        self.reason = Some(word.into());
    }

    pub fn note_paths(&mut self, command: &str, known: &[String]) {
        let Some(call) = self.calls.last_mut() else {
            return;
        };
        assert!(call.calls.is_empty());
        assert!(!command.is_empty());
        let is_part = |c: char| c.is_alphanumeric() || "/._-@+".contains(c);
        let words = command.split(|c| !is_part(c));
        for path in words.map(|word| word.trim_start_matches("./")) {
            let is_new = !call.reads.iter().any(|read| read == path);
            if is_new && known.iter().any(|one| one == path) {
                call.reads.push(path.to_owned());
            }
        }
    }

    pub(crate) fn is_idle(&self) -> bool {
        assert!(self.calls.iter().all(|call| call.checks.is_empty()));
        self.calls.is_empty() && self.checks.is_empty()
    }

    pub fn level(&self) -> Effort {
        assert!(self.calls.is_empty());
        assert!(self.assigned.is_none() || self.effort.is_some());
        self.assigned.or(self.effort).unwrap_or_default()
    }

    pub fn writer(&self) -> Option<&String> {
        assert!(self.calls.is_empty());
        let is_idle = matches!(
            self.reason.as_deref(),
            Some("discarded" | "interrupted" | "no_answer" | "provider_failure")
        );
        let writer = self.model.as_ref();
        writer.filter(|writer| !is_idle && !writer.is_empty())
    }

    fn allocate(&mut self, share: impl Fn(u64) -> u64) {
        assert!(self.calls.is_empty());
        let before = self.charged();
        if self.reported_usd.is_some() {
            self.reported_usd = before.map(|nano| share(nano) as f64 / 1e9);
        }
        self.estimated_nano_usd = self.estimated_nano_usd.map(share);
        assert!(self.charged() <= before);
    }

    pub(crate) fn bills(&self) -> &[Self] {
        let bills = match &self.calls[..] {
            [] => std::slice::from_ref(self),
            calls => calls,
        };
        assert!(!bills.is_empty());
        assert!(bills.iter().all(|bill| bill.calls.is_empty()));
        bills
    }

    fn bills_mut(&mut self) -> &mut [Self] {
        assert!(self.calls.iter().all(|call| call.calls.is_empty()));
        match self.calls.is_empty() {
            true => std::slice::from_mut(self),
            false => &mut self.calls,
        }
    }

    pub(crate) fn nano_usd(&self) -> u64 {
        let billed = self
            .bills()
            .iter()
            .filter_map(|bill| bill.estimated_nano_usd);
        billed.fold(0, u64::saturating_add)
    }

    fn valid_usage(&self) -> bool {
        use symbiote_core::{WAY_BYTES_MAX, WAYS_MAX};
        self.ways.len() <= WAYS_MAX
            && self.ways.iter().all(|way| way.len() <= WAY_BYTES_MAX)
            && self.way_reports.len() <= LISTED_MAX
            && self.way_reports.iter().all(|report| {
                report.bug > 0
                    && report.open.len() <= WAYS_MAX
                    && report.open.iter().all(|&nr| nr < WAYS_MAX)
            })
            && self.member_votes.len() < LISTED_MAX
            && self.member_severities.len() < LISTED_MAX
            && self
                .cached_tokens
                .is_none_or(|n| self.input_tokens.is_some_and(|input| n <= input))
            && self.estimated_nano_usd.is_none_or(|n| {
                n <= 2_000_000_000_000
                    && self.output_tokens.is_some() == self.input_tokens.is_some()
            })
            && self
                .reported_usd
                .is_none_or(|v| v.is_finite() && (0.0..=1e6).contains(&v))
    }

    pub(crate) fn approvers(&self) -> BTreeSet<&str> {
        let votes = self.calls.iter();
        let votes = votes.filter(|call| call.reason.as_deref() == Some("approved"));
        let voters = votes.filter_map(|vote| vote.model.as_deref());
        let families: BTreeSet<_> = voters.map(symbiote_core::model_family).collect();
        assert!(families.len() <= self.calls.len());
        families
    }

    pub(crate) fn is_approved_by(&self, models: &[String]) -> bool {
        assert!(models.iter().all(|model| !model.is_empty()));
        let families = self.approvers();
        let mut voted = models
            .iter()
            .map(|model| symbiote_core::model_family(model));
        voted.any(|family| families.contains(family))
    }

    pub(crate) fn has_outsider(&self, related: &[String]) -> bool {
        assert!(related.iter().all(|model| !model.is_empty()));
        let approvers = self.approvers();
        let family = symbiote_core::model_family;
        let is_kin = |voter: &&str| related.iter().any(|model| family(model) == *voter);
        assert!(approvers.len() <= self.calls.len());
        approvers.is_empty() || !approvers.iter().all(is_kin)
    }

    pub fn has_held(&self) -> bool {
        assert!(self.guards.len() <= crate::learning::GUARDS_ALL_MAX);
        assert!(self.guards.values().all(|label| !label.is_empty()));
        let mut labels = self.guards.values();
        labels.all(|label| ["pass", STALE].contains(&label.as_str()))
    }

    pub(crate) fn clean_suite(&self) -> bool {
        let suite = self.checks.iter().filter(|c| c.phase == "check");
        let clean = symbiote_core::clean_suite(self.differential_pass, suite.map(|c| c.code))
            && self.checks.iter().all(|c| c.code == 0)
            && self.has_held();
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
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let stages = self.stages.iter().chain(&self.prior_attempts);
        let spent = stages.map(|stage| stage.meter.nano_usd());
        spent.fold(0, u64::saturating_add)
    }

    pub(crate) fn approved(&self, action: Action) -> Option<&Meter> {
        let approved = |s: &&Stage| s.action == action && s.result == "approved";
        assert!(self.stages.len() <= STAGES_MAX);
        let stage = self.stages.iter().rfind(approved)?;
        assert!(stage.is_done());
        Some(&stage.meter)
    }

    pub(crate) fn approval(&self) -> Option<Meter> {
        let vote = |meter: &Meter| Meter {
            model: meter.model.clone(),
            effort: meter.effort,
            reason: meter.reason.clone(),
            summary: meter.summary.clone(),
            ..Meter::default()
        };
        let judge = self.approved(Action::Judge)?;
        let approved = |call: &&Meter| call.reason.as_deref() == Some("approved");
        let calls: Vec<_> = judge.calls.iter().filter(approved).map(vote).collect();
        assert!(calls.len() <= judge.calls.len());
        assert!(calls.iter().all(|call| call.estimated_nano_usd.is_none()));
        (!calls.is_empty()).then(|| Meter {
            calls,
            ways: judge.ways.clone(),
            ..vote(judge)
        })
    }

    pub(crate) fn objections(&self, known: usize) -> impl Iterator<Item = &String> {
        assert!(known <= self.stages.len());
        assert!(self.fingerprint.is_some());
        self.stages[known..]
            .iter()
            .filter(|s| s.action != Action::Judge && !matches!(&*s.result, "approved" | "passed"))
            .chain(self.prior_attempts.iter().filter(|s| s.is_refusal()))
            .filter_map(|s| s.meter.summary.as_ref())
    }

    fn open_late(&mut self) -> Option<&mut Stage> {
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let mut late = self.prior_attempts.iter_mut();
        let open = late.find(|stage| stage.duration_ms.is_none());
        assert!(open.as_ref().is_none_or(|open| open.result == "pending"));
        open
    }

    fn oldest_check(&self) -> Option<usize> {
        assert!(self.outcome.is_some());
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let is_unpaid = |s: &Stage| s.meter.calls.is_empty();
        let is_check = |s: &Stage| matches!(s.action, Action::Prove | Action::Verify);
        let mut attempts = self.prior_attempts.iter();
        attempts.position(|s| is_check(s) && is_unpaid(s))
    }

    pub(crate) fn is_full(&self) -> bool {
        let is_full = self.prior_attempts.len() == ATTEMPTS_MAX && self.oldest_check().is_none();
        assert!(self.run.proposal.is_some());
        assert!(!is_full || !self.prior_attempts.is_empty());
        is_full
    }

    pub(crate) fn begin_late(&mut self, action: Action) -> Result<u64> {
        assert!(self.outcome.is_some());
        assert!(!matches!(action, Action::Repair | Action::Publish));
        ensure!(self.open_late().is_none(), "an attempt is running");
        let is_idle = |stage: &mut Stage| stage.result == "error" && stage.meter.is_idle();
        self.prior_attempts.pop_if(is_idle);
        ensure!(!self.is_full(), "history full");
        let begun = self.begun_ms()?;
        if self.prior_attempts.len() == ATTEMPTS_MAX {
            let oldest = self.oldest_check().context("history full")?;
            self.prior_attempts.remove(oldest);
        }
        self.prior_attempts.push(Stage::pending(action, begun));
        assert!(self.open_late().is_some());
        Ok(begun)
    }

    pub(crate) fn latest(&self) -> u64 {
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let known = self.stages.iter().chain(&self.prior_attempts);
        known.map(|stage| stage.started_ms).max().unwrap_or(0)
    }

    fn begun_ms(&self) -> Result<u64> {
        let latest = self.latest();
        let begun = now()?.max(latest.saturating_add(1));
        assert!(begun > latest);
        assert!(begun > 0);
        Ok(begun)
    }

    pub(crate) fn exhausted_verification(&self) -> bool {
        assert!(self.run.proposal.is_some());
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let failures = self
            .prior_attempts
            .iter()
            .rev()
            .filter(|s| s.action == Action::Verify)
            .take_while(|s| s.result != "passed")
            .filter(|s| s.meter.reason.as_deref() == Some("machine_out_of_memory"))
            .count();
        failures >= symbiote_core::schedule::CUT_OFFS_MAX as usize
    }

    pub(crate) fn rechecks(&self, after: u64) -> impl Iterator<Item = &Stage> {
        assert!(self.run.proposal.is_some());
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        self.prior_attempts
            .iter()
            .rev()
            .filter(move |s| s.started_ms > after && s.action != Action::Hunt && s.is_done())
    }

    pub(crate) fn last_recheck(&self, after: u64) -> Option<(Action, Option<bool>)> {
        let last = self.rechecks(after).next()?;
        let is_shown = |replay: &String| replay.starts_with("assertion:");
        let is_told = last.meter.clean_suite() || last.meter.replays.iter().any(is_shown);
        let is_good = match (last.action, &*last.result) {
            (_, "reproduced" | "passed" | "approved") => Some(true),
            (Action::Prove, "invalid_probe" | "inconsistent") => None,
            (Action::Verify, "checks_failed") if !is_told => None,
            _ => Some(false),
        };
        assert_ne!(last.action, Action::Repair);
        Some((last.action, is_good))
    }

    fn checked_on(&mut self, action: Action, head: String) {
        assert!(!head.is_empty());
        assert!(self.run.id > 0);
        match action {
            Action::Prove => self.proof_on = Some(head),
            Action::Verify => self.tested_on = Some(head),
            _ => {}
        }
    }

    pub(crate) fn rechecked(
        &mut self,
        head: &str,
        sheet: Sheet,
        reply: Result<&Reply, &anyhow::Error>,
    ) -> Result<()> {
        assert!(self.run.proposal.is_some());
        let (label, meter) = self.told(sheet, reply);
        let open = self.open_late().context("missing re-check")?;
        assert_ne!(open.action, Action::Repair);
        let action = open.action;
        open.measure(label, meter)?;
        if reply.is_ok() {
            self.checked_on(action, head.into());
        }
        Ok(())
    }

    pub(crate) fn final_verification(&self) -> Option<&Stage> {
        assert!(self.stages.len() <= STAGES_MAX);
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
        assert_eq!(stage.action, Action::Verify);
        let replays = [symbiote_core::REPLAYS, 0][usize::from(self.is_update())];
        stage.result == "passed"
            && stage.duration_ms.is_some()
            && stage.meter.replays.len() == replays
            && stage.meter.replays.iter().all(|r| r == "pass")
            && stage.meter.clean_suite()
    }

    fn is_update(&self) -> bool {
        let mut resolved = self.stages.iter().filter(|s| s.result == "resolved");
        assert!(self.stages.len() <= STAGES_MAX);
        assert!(resolved.clone().all(|s| s.action == Action::Prove));
        resolved.next().is_some()
    }

    pub(crate) fn can_be_sent(&self) -> bool {
        let verify = self.final_verification();
        assert!(verify.is_none_or(|s| s.action == Action::Verify));
        let is_compared = verify.is_some_and(|s| s.result == "passed" && s.meter.differential_pass);
        let is_clean = self.clean_suite();
        assert!(!is_clean || !is_compared);
        is_clean || is_compared && self.is_update()
    }

    pub(crate) fn is_invariant_wrong(&self) -> bool {
        let is_so = self.stages.iter().any(|s| s.result == "wrong_invariant");
        assert!(
            !is_so
                || self
                    .outcome
                    .is_none_or(|end| !symbiote_core::bug::is_real(end))
        );
        is_so
    }

    pub(crate) fn last_word(&self) -> Option<&String> {
        let mut said = self.stages.iter().map(|stage| stage.meter.summary.as_ref());
        said.rfind(Option::is_some)
            .flatten()
            .or(self.covered.as_ref())
    }

    pub(crate) fn rule_id(&self) -> Option<&String> {
        self.approved(Action::Review)?.rule_id.as_ref()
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
        assert_eq!(self.outcome.is_some(), self.finished_ms.is_some());
        match self.feedback {
            Some(Feedback::FalsePositive) => Some(Outcome::Refuted),
            _ => self.outcome,
        }
    }

    pub(crate) fn is_settled(&self) -> bool {
        assert_eq!(self.outcome.is_some(), self.finished_ms.is_some());
        self.feedback == Some(Feedback::FalsePositive)
            || matches!(self.outcome, Some(Outcome::Ready | Outcome::Declined))
    }

    pub(crate) fn refusal(&self) -> Option<&String> {
        let end = self.delivery.as_ref();
        let why = end.filter(|end| end.merged.is_none())?.note.as_ref()?;
        assert!(self.outcome.is_some());
        assert!(!why.is_empty());
        Some(why)
    }

    pub(crate) fn refused_by(&self) -> impl Iterator<Item = &String> {
        assert!(self.stages.len() <= STAGES_MAX);
        let refused = self.stages.iter().filter(|s| s.is_refusal());
        let votes = refused.flat_map(|s| s.meter.bills());
        let votes = votes.filter(|vote| vote.reason.as_deref() == Some("rejected"));
        votes.filter_map(Meter::writer)
    }

    pub(crate) fn is_just_refused(&self) -> bool {
        assert!(self.stages.len() <= STAGES_MAX);
        let last = self.stages.iter().rfind(|s| s.is_done());
        last.is_some_and(Stage::is_refusal)
    }

    pub(crate) fn refusals(&self) -> usize {
        assert!(self.stages.len() <= STAGES_MAX);
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let stages = self.stages.iter().chain(&self.prior_attempts).rev();
        let is_approval = |s: &Stage| s.action == Action::Review && s.result == "approved";
        let since = stages.take_while(|s| !is_approval(s));
        let is_unreal = self.outcome == Some(Outcome::Refuted);
        let refused = since.filter(|s| s.is_refusal());
        let count = refused.skip(usize::from(is_unreal)).count();
        assert!(count <= self.stages.len() + self.prior_attempts.len());
        count
    }

    pub(crate) fn share(
        &mut self,
        stages: &[Stage],
        label: Option<&str>,
        (own, count): (usize, usize),
        mark: impl Fn(&mut Meter),
    ) {
        assert!(self.outcome.is_none() && !self.is_pending());
        assert!((1..count).contains(&own));
        for (stage, nr) in stages.iter().zip(1..) {
            let mut meter = stage.meter.clone();
            meter.rule_id = None;
            for bill in meter.bills_mut() {
                if let Some((_, vote)) = bill.member_votes.iter().find(|(id, _)| *id == self.run.id)
                {
                    bill.mark_vote(*vote);
                }
                if stage.action == Action::Review {
                    bill.severity = bill
                        .member_severities
                        .iter()
                        .find_map(|&(id, grade)| (id == self.run.id).then_some(grade));
                }
                bill.allocate(|cost| cost / count as u64 * own as u64);
                (bill.input_tokens, bill.output_tokens) = (None, None);
                (bill.cached_tokens, bill.reasoning_tokens) = (None, None);
                (bill.request, bill.duration_ms) = (None, None);
            }
            let is_last = nr == stages.len();
            if is_last {
                mark(&mut meter);
            }
            let label = label.filter(|_| is_last).unwrap_or(&stage.result);
            self.stages.push(Stage {
                action: stage.action,
                started_ms: stage.started_ms,
                duration_ms: stage.duration_ms.map(|ms| ms / count as u64 * own as u64),
                result: label.to_owned(),
                meter,
            });
        }
    }

    pub(crate) fn shared(&mut self, last: usize, shares: usize, count: usize) {
        assert!(shares < count);
        assert!(last <= self.stages.len());
        let from = self.stages.len() - last;
        for stage in &mut self.stages[from..] {
            stage.retain_share(shares, count);
        }
    }

    pub(crate) fn has_draft(&self) -> bool {
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        let mut stages = self.stages.iter().chain(&self.prior_attempts);
        stages.any(|stage| stage.action == Action::Repair)
    }

    pub(crate) fn is_overtaken(&self) -> bool {
        assert!(self.outcome.is_some() || self.delivery.is_none());
        self.outcome == Some(Outcome::Stale) && self.run.proposal.is_none() && !self.has_draft()
    }

    pub(crate) fn is_reproduced(&self) -> bool {
        assert!(self.stages.len() <= STAGES_MAX);
        let mut stages = self.stages.iter();
        stages.any(|s| s.action == Action::Prove && s.result == "reproduced")
    }

    pub(crate) fn has_listed(&self) -> bool {
        assert!(self.stages.len() <= STAGES_MAX);
        let is_find = |s: &Stage| s.action == Action::Hunt && s.result == "found";
        let has_listed =
            self.run.bug.is_none() && self.run.row.is_some() && self.stages.iter().any(is_find);
        assert!(!has_listed || !self.stages.is_empty());
        has_listed
    }

    pub(crate) fn finders(&self) -> impl Iterator<Item = &String> {
        assert!(self.stages.len() <= STAGES_MAX);
        let stages = self.stages.iter();
        let hunts = stages.filter(|s| s.action == Action::Hunt && s.result == "found");
        hunts.filter_map(|s| s.meter.model.as_ref())
    }

    pub(crate) fn writers(&self) -> impl Iterator<Item = &String> {
        assert!(self.stages.len() <= STAGES_MAX);
        let stages = self.stages.iter();
        let drafts = stages.filter(|s| s.action == Action::Repair && s.result == "proposed");
        drafts.flat_map(|stage| {
            let calls = stage.meter.calls.iter().filter_map(Meter::writer);
            calls.chain(&stage.meter.model)
        })
    }

    pub(crate) fn validate(&self, id: u64) -> Result<()> {
        self.validate_head(id)?;
        self.validate_stages()
    }

    fn validate_head(&self, id: u64) -> Result<()> {
        ensure!(
            id != 0 && self.run.id == id && self.version == 1,
            "wrong trace id or version"
        );
        ensure!(
            self.changed.len() <= crate::learning::FILES_PER_REPAIR + 1
                && self.companions.len() < crate::learning::FILES_PER_REPAIR
                && self.flaky.len() <= FLAKY_MAX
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
        assert_eq!(self.run.id, id);
        assert!(self.companions.len() < crate::learning::FILES_PER_REPAIR);
        Ok(())
    }

    fn validate_stages(&self) -> Result<()> {
        let is_open = |stage: &&Stage| stage.duration_ms.is_none();
        ensure!(
            self.stages.len() <= STAGES_MAX
                && self.prior_attempts.len() <= ATTEMPTS_MAX
                && self.stages.iter().rev().skip(1).filter(is_open).count() == 0
                && self.prior_attempts.iter().filter(is_open).count() <= 1,
            "unresolved prior stage"
        );
        for s in self.stages.iter().chain(&self.prior_attempts) {
            ensure!(
                s.meter.calls.len() <= 2048
                    && s.meter
                        .calls
                        .iter()
                        .all(|m| m.calls.is_empty() && m.valid_usage())
                    && s.meter.checks.len() <= crate::learning::CHECKS_MAX
                    && s.meter.replays.len() <= symbiote_core::REPLAYS
                    && s.meter.guards.len() <= crate::learning::GUARDS_ALL_MAX
                    && s.meter.valid_usage()
                    && s.result.len() <= 64
                    && s.meter.summary.as_ref().is_none_or(|v| v.len() <= 4800),
                "invalid stage"
            );
        }
        assert!(self.stages.len() <= STAGES_MAX);
        assert!(self.prior_attempts.len() <= ATTEMPTS_MAX);
        Ok(())
    }

    pub(crate) fn new(run: &Ticket) -> Result<Self> {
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
            flaky: vec![],
            left: None,
            pile: None,
            departed: vec![],
            landed_under: None,
            proof_on: None,
            tested_on: None,
        })
    }

    pub(crate) fn is_pending(&self) -> bool {
        let is_done = |stage: &Stage| stage.duration_ms.is_some();
        assert!(self.stages.iter().rev().skip(1).all(is_done));
        self.stages.last().is_some_and(|last| !is_done(last))
    }

    pub(crate) fn begin(&mut self, action: Action) -> Result<()> {
        ensure!(!self.is_pending(), "a stage is running");
        assert!(self.outcome.is_none());
        let is_unpaid = |stage: &Stage| stage.result == "error" && stage.meter.calls.is_empty();
        let why = |stage: &Stage| (stage.action, stage.meter.reason.clone());
        if let [.., one, two] = &self.prior_attempts[..]
            && (is_unpaid(one) && is_unpaid(two) && why(one) == why(two))
        {
            self.prior_attempts.pop();
        }
        self.stages.push(Stage::pending(action, self.begun_ms()?));
        assert!(self.is_pending());
        Ok(())
    }

    pub(crate) fn measured(
        &mut self,
        sheet: Sheet,
        reply: Result<&Reply, &anyhow::Error>,
    ) -> Result<()> {
        ensure!(self.is_pending(), "missing pending stage");
        assert!(self.outcome.is_none());
        let (label, meter) = self.told(sheet, reply);
        let last = self.stages.last_mut().context("missing stage")?;
        last.measure(label, meter)?;
        let action = last.action;
        if reply.is_ok() {
            self.checked_on(action, self.run.base.head.clone());
        }
        assert!(!self.is_pending());
        Ok(())
    }

    fn told(
        &mut self,
        mut sheet: Sheet,
        reply: Result<&Reply, &anyhow::Error>,
    ) -> (&'static str, Meter) {
        let begun = sheet.origin.as_ref().map(|own| (own.run, own.attempt));
        assert!(begun.is_none_or(|own| own == (self.run.id, self.latest())));
        let label = match reply {
            Ok(reply) => self.reply(reply, &mut sheet),
            Err(error) => {
                sheet.meter.reason = Some(category(error));
                "error"
            }
        };
        assert!(!label.is_empty());
        assert_ne!(label, "pending");
        if self.run.proposal.is_none()
            && label == "passed"
            && let Some(probes) = sheet.reproved
        {
            assert!(symbiote_core::reproduced(&probes).is_some());
            let proof = self.stages.iter_mut().rfind(|s| s.action == Action::Prove);
            if let Some(proof) = proof.filter(|s| s.result == "reproduced") {
                proof.meter.replays = observations(&probes);
            }
        }
        (label, sheet.meter)
    }

    fn cut_off(&mut self) -> Result<()> {
        if self.is_pending() {
            let last = self.stages.last_mut().context("missing stage")?;
            last.finish("interrupted", now()?.saturating_sub(last.started_ms));
        }
        assert!(!self.is_pending());
        Ok(())
    }

    pub(crate) fn set_aside(&mut self) -> Result<()> {
        assert!(self.outcome.is_none());
        self.cut_off()?;
        let is_lost = |stage: &mut Stage| matches!(&*stage.result, "error" | "interrupted");
        self.prior_attempts.extend(self.stages.pop_if(is_lost));
        assert!(self.stages.last_mut().is_none_or(|last| !is_lost(last)));
        Ok(())
    }

    pub(crate) fn complete(&mut self, outcome: Outcome) -> Result<()> {
        assert!(matches!(self.outcome, None | Some(Outcome::Ready)));
        self.cut_off()?;
        self.outcome = Some(outcome);
        self.finished_ms = Some(now()?);
        assert!(!self.is_pending());
        Ok(())
    }

    pub(crate) fn claimed(&mut self, claim: &Claim) {
        assert!(!self.run.target.is_empty());
        let (target, existing) = (&self.run.target, claim.existing.as_deref());
        let key = claim_fingerprint(target, &claim.probe, existing, &claim.title);
        assert_eq!(key.len(), 64);
        self.title = Some(claim.title.clone());
        self.fingerprint = Some(key);
    }

    pub(crate) fn matches_rules(&self, rules: &str) -> bool {
        assert_eq!(rules.len(), 64);
        assert!(self.run.id > 0);
        let saved = self.knobs.as_ref();
        let saved = saved.and_then(|knobs| knobs["file_rules"].as_str());
        saved.is_none_or(|saved| saved == rules)
    }

    pub(crate) fn planned(&mut self, plan: &Plan) {
        assert_eq!(plan.base, self.run.base);
        assert_eq!(plan.target, self.run.target);
        self.runtime = Some(plan.recipe.runtime);
        self.lens = Some(plan.lens);
        let mut knobs = json!(symbiote_core::knobs::KNOBS);
        knobs["file_rules"] = json!(plan.file_rules);
        self.knobs = Some(knobs);
        assert!(self.matches_rules(&plan.file_rules));
        let is_code = plan.editable.contains_key(&plan.target);
        self.advice = is_code.then(|| plan.advice.clone());
        self.companions = plan.companions.iter().map(|f| f.path.clone()).collect();
        assert!(self.companions.len() < crate::learning::FILES_PER_REPAIR);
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

    fn reply(&mut self, reply: &Reply, sheet: &mut Sheet) -> &'static str {
        if let Some(note) = sheet.covered.take() {
            self.covered = Some(note);
        }
        match reply {
            Reply::Simulate(Verdict::Failed { .. }) => "found",
            Reply::Simulate(Verdict::Skipped) => "skipped",
            Reply::Simulate(Verdict::Passed) | Reply::Baseline => "passed",
            Reply::Hunt(Some(claim)) => {
                assert!(claim.existing.is_none());
                self.claimed(claim);
                "found"
            }
            Reply::Rows(_) if reply.has_rows() => "written",
            Reply::Rows(_) | Reply::Hunt(None) => "no_finding",
            Reply::Recurrence(_) => "recurrence",
            Reply::Listed => "found",
            Reply::KnownFinding => "duplicate",
            Reply::InvalidProbe => "invalid_probe",
            Reply::WrongInvariant => "wrong_invariant",
            Reply::SourcesDisagree => "sources_disagree",
            Reply::Judge(true) | Reply::Review(true) => "approved",
            Reply::Parted { fits, .. } => {
                let is_read = self
                    .stages
                    .last()
                    .is_some_and(|s| s.action == Action::Review);
                ["parted", "approved"][usize::from(*fits && is_read)]
            }
            Reply::Judge(false) | Reply::Review(false) => "rejected",
            Reply::Updated(fix) => {
                self.edited_paths(&fix.edit);
                "resolved"
            }
            Reply::Installed(true) => "passed",
            Reply::Installed(false) => "checks_failed",
            Reply::Repair(None) => "no_valid_edit",
            Reply::Repair(Some(edit)) => {
                self.edited_paths(edit);
                "proposed"
            }
            Reply::Prove(probes) => {
                sheet.meter.replays = observations(probes);
                match symbiote_core::reproduced(probes) {
                    Some(_) => "reproduced",
                    _ if probes.iter().all(|p| matches!(p, Observation::Pass)) => "did_not_fail",
                    _ if probes.contains(&Observation::TimedOut) => "invalid_probe",
                    _ if probes.contains(&Observation::Other) => "invalid_probe",
                    _ => "inconsistent",
                }
            }
            Reply::Verify { checks, probes } => {
                sheet.meter.replays = observations(probes);
                if !checks {
                    "checks_failed"
                } else if probes.iter().all(|p| matches!(p, Observation::Pass)) {
                    "passed"
                } else {
                    "probe_failed"
                }
            }
            Reply::Publish { .. } => "completed",
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Evidence {
    pub(crate) claim: Claim,
    #[serde(default)]
    pub(crate) failure: Option<String>,
    #[serde(default)]
    pub(crate) judge_reasons: Vec<String>,
}

const TRACE: &str = "SELECT json_array(json(record),
    coalesce(record -> '$.run.pile_notes', record -> '$.run.call_notes'))
    FROM trace WHERE id = ?1";
#[derive(Deserialize)]
struct CallNote(
    usize,
    usize,
    Option<usize>,
    Vec<(u64, symbiote_core::Severity)>,
    #[serde(default)] Option<Vec<(u64, Option<bool>)>>,
);

pub(crate) fn separate(stages: &mut Value, pile: bool) -> Vec<Value> {
    let mut notes = Vec::new();
    let stages = stages.as_array_mut().expect("journal stages");
    assert!(stages.len() <= STAGES_MAX);
    for (nr, stage) in stages.iter_mut().enumerate() {
        let calls = stage
            .pointer_mut("/meter/calls")
            .and_then(Value::as_array_mut);
        for (at, call) in calls.into_iter().flatten().enumerate() {
            let call = call.as_object_mut().expect("a call");
            let bytes = call.remove("case_bytes");
            let grades = call.remove("member_severities");
            let votes = pile.then(|| call.remove("member_votes")).flatten();
            if bytes.is_some() || grades.is_some() || votes.is_some() {
                let grades = grades.unwrap_or_else(|| json!([]));
                assert!(grades.is_array());
                notes.push(match votes {
                    Some(votes) => json!([nr, at, bytes, grades, votes]),
                    None => json!([nr, at, bytes, grades]),
                });
            }
        }
    }
    notes
}

const HEADS: &str = "SELECT concat('{\"stages\":[],\"prior_attempts\":[],',
    substr(json_remove(record, '$.advice'), 2))
    FROM run WHERE id > (SELECT max(id) FROM run) - ?1 ORDER BY id DESC";
const STAGES: &str = "SELECT concat('[', id, ',[', (
        SELECT group_concat(record)
        FROM (SELECT record FROM stage WHERE run = run.id ORDER BY nr)
    ), '],[', (
        SELECT group_concat(record)
        FROM (SELECT record FROM attempt WHERE run = run.id ORDER BY nr)
    ), ']]') FROM run WHERE id > (SELECT max(id) FROM run) - ?1 ORDER BY id DESC";
const FLAKY_MAX: usize = 64;
const FLAKY: &str = "SELECT json_quote(value) FROM run, json_each(record, '$.flaky')
    GROUP BY value ORDER BY max(run.id) DESC LIMIT ?1";
const RECENT: &str = "SELECT json_set(record -> '$.run', '$.outcome', record ->> '$.outcome')
    FROM run WHERE record ->> '$.outcome' IS NOT NULL ORDER BY written DESC LIMIT ?1";

pub(crate) fn trace(db: &Connection, id: u64) -> Result<Option<Trace>> {
    let mut rows = rows::<(Trace, Option<[Vec<CallNote>; 2]>)>(db, TRACE, [id])?;
    let Some((mut trace, notes)) = rows.pop() else {
        return Ok(None);
    };
    assert!(rows.is_empty());
    let lists = [&mut trace.stages, &mut trace.prior_attempts];
    for (stages, notes) in lists.into_iter().zip(notes.unwrap_or_default()) {
        for CallNote(nr, at, bytes, grades, votes) in notes {
            let stage = stages.get_mut(nr).context("missing stage")?;
            let call = stage.meter.calls.get_mut(at).context("missing call")?;
            (call.case_bytes, call.member_severities) = (bytes, grades);
            if let Some(votes) = votes {
                call.member_votes = votes;
            }
        }
    }
    trace.validate(id)?;
    assert_eq!(trace.run.id, id);
    Ok(Some(trace))
}

pub(crate) struct Window {
    pub(crate) db: Reader,
    pub(crate) heads: Vec<Trace>,
    last: u64,
}

impl Window {
    pub(crate) fn visit(self, mut visit: impl FnMut(Trace)) -> Result<()> {
        assert!((1..=WINDOW_MAX).contains(&self.last));
        let mut heads = self.heads.into_iter();
        type Steps = (u64, Vec<Stage>, Vec<Stage>);
        self.db
            .scan(STAGES, [self.last], |(id, steps, prior): Steps| {
                let mut trace = heads.next().expect("one header per run");
                ensure!(id == trace.run.id, "wrong trace id or version");
                (trace.stages, trace.prior_attempts) = (steps, prior);
                trace.validate_stages()?;
                visit(trace);
                Ok(())
            })?;
        assert!(heads.next().is_none());
        Ok(())
    }

    pub(crate) fn traces(self) -> Result<Vec<Trace>> {
        let count = self.heads.len();
        let mut runs = Vec::with_capacity(count);
        self.visit(|trace| runs.push(trace))?;
        assert_eq!(runs.len(), count);
        Ok(runs)
    }
}

pub(crate) fn update(
    db: &Saving<'_>,
    id: u64,
    f: impl FnOnce(&mut Trace) -> Result<()>,
) -> Result<()> {
    let mut run = trace(db, id)?.context("unknown run")?;
    let known = run.stages.len() + run.prior_attempts.len();
    f(&mut run)?;
    assert_eq!(id, run.run.id);
    assert!(run.stages.len() + run.prior_attempts.len() >= known);
    save(db, &run)
}

pub(crate) fn save(db: &Saving<'_>, trace: &Trace) -> Result<()> {
    assert!(trace.run.id > 0);
    assert!(trace.outcome.is_none() || !trace.is_pending());
    trace.validate(trace.run.id)?;
    let stages = trace.stages.iter().chain(&trace.prior_attempts);
    let mut calls = stages.flat_map(|stage| &stage.meter.calls);
    let pile = calls
        .clone()
        .any(|call| call.member_votes.len().max(call.member_severities.len()) > 2);
    let record = if pile
        || trace.run.pool.is_some()
        || calls.any(|call| call.case_bytes.is_some() || !call.member_severities.is_empty())
    {
        let mut record = json!(trace);
        let notes = ["stages", "prior_attempts"].map(|key| {
            record
                .get_mut(key)
                .map(|s| separate(s, pile))
                .unwrap_or_default()
        });
        let key = if pile { "pile_notes" } else { "call_notes" };
        record["run"][key] = json!(notes);
        if let Some(total) = trace.run.pool {
            record["run"]["account"] = json!(trace.account(total));
        }
        database::record(&record, TRACE_BYTES_MAX)?
    } else {
        database::record(trace, TRACE_BYTES_MAX)?
    };
    if trace.feedback == Some(Feedback::FalsePositive) {
        line::restore_bugs(db)?;
    }
    db.execute("INSERT INTO trace (record) VALUES (?1)", [record])?;
    let Some(outcome) = trace.outcome else {
        return Ok(());
    };
    line::close(db, trace.run.id, outcome)?;
    let bug = trace.run.bug.filter(|_| outcome != Outcome::Ready);
    bug.map_or(Ok(()), |bug| bugs::settle(db, bug, trace.run.id))
}

pub(crate) fn prove(db: &Saving<'_>, id: u64, proof: &Value) -> Result<()> {
    assert!(id > 0);
    assert_eq!(proof["run"]["id"], id);
    let record = database::record(proof, PROOF_BYTES_MAX)?;
    let saved = db.execute("UPDATE run SET proof = ?2 WHERE id = ?1", (id, record))?;
    ensure!(saved == 1, "proof without a run");
    Ok(())
}

pub(crate) fn close_late(db: &Saving<'_>, id: u64) -> Result<bool> {
    assert!(id > 0);
    let mut run = trace(db, id)?.context("missing trace")?;
    let Some(open) = run.open_late() else {
        return Ok(false);
    };
    open.finish("interrupted", now()?.saturating_sub(open.started_ms));
    assert!(run.open_late().is_none());
    save(db, &run)?;
    Ok(true)
}

pub(crate) fn flaked(db: &Saving<'_>, id: u64, tests: Vec<String>) -> Result<()> {
    assert!(id > 0);
    assert!(tests.iter().all(|test| !test.is_empty()));
    if tests.is_empty() {
        return Ok(());
    }
    update(db, id, |trace| {
        trace.flaky.extend(tests);
        trace.flaky.truncate(FLAKY_MAX);
        Ok(())
    })
}

pub(crate) fn explain(db: &Saving<'_>, id: u64, reason: &str) -> Result<()> {
    assert!(!reason.is_empty());
    update(db, id, |trace| {
        assert!(trace.outcome.is_some());
        let last = trace.stages.last_mut().context("missing stage")?;
        last.meter.summary = Some(clipped(reason, crate::state::REASON_BYTES_MAX).to_owned());
        Ok(())
    })
}

pub(crate) fn refuse(db: &Saving<'_>, id: u64, feedback: Feedback, why: &str) -> Result<()> {
    assert_ne!(feedback, Feedback::Useful);
    update(db, id, |trace| {
        let is_over = trace.outcome.is_some();
        ensure!(is_over, "a model works on it, try again soon");
        assert!(trace.fingerprint.is_some());
        trace.feedback = Some(feedback);
        Ok(())
    })?;
    explain(db, id, why)
}

impl Repo {
    pub fn last_run(&self) -> Result<u64> {
        let last = self.read::<Option<u64>>("SELECT json_quote(max(id)) FROM run", [])?;
        assert!(last.len() <= 1);
        assert_ne!(last.first(), Some(&Some(0)));
        Ok(last.into_iter().flatten().next().unwrap_or(0))
    }

    pub fn recent(&self) -> Result<Vec<crate::Record>> {
        let ended: Vec<crate::Record> = self.read(RECENT, [crate::state::HISTORY_MAX as u32])?;
        assert!(ended.len() <= crate::state::HISTORY_MAX);
        assert!(ended.iter().all(|run| run.ticket.id > 0));
        Ok(ended)
    }

    pub fn flaky(&self) -> Result<Vec<String>> {
        let tests: Vec<String> = self.read(FLAKY, [FLAKY_MAX as u32])?;
        assert!(tests.len() <= FLAKY_MAX);
        assert!(tests.iter().all(|test| !test.is_empty()));
        Ok(tests)
    }

    pub(crate) fn evidence(&self, id: u64) -> Result<Option<Evidence>> {
        assert!(id > 0);
        let sql = "SELECT coalesce(proof -> '$.candidate.proof', proof -> '$.proof', proof)
            FROM run WHERE id = ?1 AND proof IS NOT NULL";
        Ok(self.read(sql, [id])?.pop())
    }

    pub(crate) fn trace(&self, id: u64) -> Result<Option<Trace>> {
        let db = self.store().saved()?;
        db.map_or(Ok(None), |db| trace(&db, id))
    }

    pub(crate) fn window(&self, head: &str, last: u64) -> Result<Window> {
        ensure!((1..=WINDOW_MAX).contains(&last), "invalid window");
        let db = self.moment(head)?;
        let heads: Vec<Trace> = db.read(HEADS, [last])?;
        heads
            .iter()
            .try_for_each(|run| run.validate_head(run.run.id))?;
        assert!(heads.len() as u64 <= last);
        assert!(heads.windows(2).all(|w| w[0].run.id > w[1].run.id));
        Ok(Window { db, heads, last })
    }

    pub fn written(&self, since: u64) -> Result<Vec<(u64, Value, Value)>> {
        let sql = "SELECT json_array(written, json(record), json(proof)) FROM trace
            WHERE written > ?1 ORDER BY written LIMIT ?2";
        let runs = self.read::<(u64, Value, Value)>(sql, [since, BATCH_MAX])?;
        assert!(runs.len() as u64 <= BATCH_MAX);
        assert!(runs.iter().all(|(written, ..)| *written > since));
        Ok(runs)
    }

    pub fn feedback(&self, id: u64, feedback: Feedback) -> Result<Trace> {
        assert!(id > 0);
        self.change(|db| {
            update(db, id, |run| {
                let is_found = run.outcome.is_some() && run.fingerprint.is_some();
                ensure!(is_found, "no finding for feedback");
                let is_landed = run.outcome == Some(Outcome::Landed);
                let is_fit = feedback != Feedback::Regressed || is_landed;
                ensure!(is_fit, "regressed requires landed repair");
                run.feedback = Some(feedback);
                Ok(())
            })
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
