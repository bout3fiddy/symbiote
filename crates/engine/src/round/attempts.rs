use super::*;
use crate::normalized_text;
use std::collections::BTreeSet;
use symbiote_core::Retries;

const FAILURES_MAX: usize = 8;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempts {
    retries: Retries,
    correction: Option<Value>,
    recording: Option<String>,
    pub(super) failures: Vec<String>,
    pub(super) finder: Option<String>,
    author: Option<String>,
    approved_proof: Option<Proof>,
    failed_edit_hashes: BTreeSet<String>,
    last_edit_hash: Option<String>,
    pub(super) approval: Option<Sheet>,
    approved_patch: Option<String>,
    #[serde(skip)]
    pub(super) thread: Option<(String, Value)>,
    #[serde(skip)]
    panel: Vec<(String, Value)>,
    continued: bool,
}

pub(crate) fn clipped(text: &str, bytes_max: usize) -> String {
    let mut end = text.len().min(bytes_max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    assert!(end <= bytes_max);
    assert!(end == text.len() || end + 4 > bytes_max);
    text[..end].to_owned()
}

impl Attempts {
    pub(super) fn resume(&mut self, known: Known) {
        assert!(!self.retries.known);
        assert!(self.thread.is_none());
        assert_eq!(self.retries.repairs, 0);
        self.retries.known = true;
        self.approval = known.approval;
        self.approved_patch = known.patch.filter(|diff| !diff.is_empty());
        for failure in &known.failures {
            self.remember(failure);
        }
    }

    fn remember(&mut self, failure: &str) {
        let failure = clipped(failure, state::REASON_BYTES_MAX);
        if !failure.is_empty() && !self.failures.contains(&failure) {
            self.failures.push(failure);
        }
        let excess = self.failures.len().saturating_sub(FAILURES_MAX);
        self.failures.drain(..excess);
        assert!(excess <= 1);
        assert!(self.failures.len() <= FAILURES_MAX);
    }

    pub(super) fn sheet(&mut self, step: &Step, state: &State, plan: &Plan) -> Sheet {
        assert!(!matches!(step, Step::Stop(_)));
        assert!(self.correction.is_none() || matches!(step, Step::Hunt | Step::Repair(_)));
        let exclude_models = match step {
            Step::Judge(_) | Step::Repair(_) => self.finder.iter().cloned().collect(),
            Step::Review(_) => self.finder.iter().chain(&self.author).cloned().collect(),
            _ => vec![],
        };
        let baseline_before = match &step {
            Step::Verify(_) | Step::Repair(_) => state
                .baseline_entry(&plan.key())
                .filter(|entry| !entry.unparsed)
                .map(|entry| entry.failures.clone()),
            _ => None,
        };
        assert!(exclude_models.len() <= 2);
        assert!(self.recording.is_none() || plan.knobs.recording);
        if matches!(step, Step::Judge(_) | Step::Review(_)) {
            assert!(
                self.finder
                    .as_ref()
                    .is_none_or(|m| exclude_models.contains(m))
            );
        }
        if matches!(step, Step::Review(_)) {
            assert!(
                self.author
                    .as_ref()
                    .is_none_or(|m| exclude_models.contains(m))
            );
        }
        let is_checked = matches!(step, Step::Verify(_) | Step::Repair(_));
        assert!(baseline_before.is_none() || is_checked);
        let is_repair = matches!(step, Step::Repair(_));
        let is_judge = matches!(step, Step::Judge(_));
        let thread = self.thread.take_if(|_| is_repair || is_judge);
        assert!(thread.is_none() || is_judge || self.correction.is_some());
        self.continued |= is_repair && thread.is_some();
        let panel = match step {
            Step::Repair(_) | Step::Review(_) => self.panel.clone(),
            _ => vec![],
        };
        Sheet {
            thread,
            panel,
            correction: self.correction.take(),
            recording: self.recording.clone().filter(|_| is_repair),
            exclude_models,
            baseline_before,
            ..Default::default()
        }
    }

    pub(super) fn observe(
        &mut self,
        step: &Step,
        reply: &mut Reply,
        sheet: &mut Sheet,
        plan: &Plan,
    ) {
        if matches!(step, Step::Hunt) && matches!(reply, Reply::Hunt(Some(_))) {
            assert!(self.approved_proof.is_none());
            self.finder = sheet.meter.model.clone();
            (self.approval, self.approved_patch) = (None, None);
            self.failures.clear();
        }
        if matches!(step, Step::Prove(_)) {
            self.recording.clone_from(&sheet.meter.recording);
        }
        if matches!(step, Step::Hunt | Step::Repair(_)) {
            self.thread = sheet.thread.take().filter(|_| !self.continued);
        }
        if matches!(step, Step::Review(_)) {
            self.panel = std::mem::take(&mut sheet.panel);
        }
        if let (Step::Judge(proof), Reply::Judge(true)) = (step, &*reply) {
            assert!(self.approved_proof.is_none());
            assert!(self.author.is_none());
            let mut proof = proof.clone();
            proof.judge_reasons = std::mem::take(&mut sheet.judge_summaries);
            self.approved_proof = Some(proof);
        }
        if reply.repair_failed() {
            self.failure(step, sheet)
        }
        if let Reply::Hunt(Some(claim)) = reply
            && let Some(other) = plan
                .blocked
                .get(&journal::fingerprint(&plan.target, &claim.probe))
        {
            sheet.meter.reason = Some(format!("same_as_{other}"));
            *reply = Reply::KnownFinding;
        }
    }

    fn failure(&mut self, step: &Step, sheet: &mut Sheet) {
        if matches!(step, Step::Verify(_))
            && let Some(h) = self.last_edit_hash.take()
        {
            let inserted = self.failed_edit_hashes.insert(h);
            assert!(inserted);
            assert!(self.failed_edit_hashes.len() <= journal::STAGES_MAX);
        }
        let detail = |c: &Value| {
            let told = ["patch_error", "check_diagnostic", "probe"].map(|key| c.get(key).cloned());
            told.into_iter().flatten().find(|value| !value.is_null())
        };
        let detail = sheet.correction.as_ref().and_then(detail).map(|v| match v {
            Value::String(text) => text,
            other => other.to_string(),
        });
        if let Some(failure) = detail
            .or(sheet.meter.summary.take())
            .or(sheet.meter.reason.clone())
        {
            self.remember(&failure);
            sheet.meter.summary = self.failures.last().cloned();
        }
    }

    pub(super) fn retry(&mut self, step: &Step, reply: &Reply, sheet: &Sheet) -> Option<Step> {
        let revise = self.retries.correction(step, reply)?;
        assert!(self.correction.is_none());
        assert_eq!(matches!(revise, Step::Hunt), matches!(step, Step::Prove(_)));
        if matches!(revise, Step::Repair(_)) {
            assert!(self.approved_proof.is_some());
        }
        let details = sheet.correction.as_ref().unwrap_or(&Value::Null);
        let prior = match step {
            Step::Prove(claim) => json!({"repair_probe":claim}),
            Step::Review(candidate) | Step::Verify(candidate) => {
                json!({"replace_patch":candidate.edit})
            }
            _ if details["prior"].is_object() => details["prior"].clone(),
            _ => json!({"invalid_edit":true}),
        };
        let probe_output = if details.is_object() {
            &details["probe"]
        } else {
            details
        };
        let failed_tests = details
            .get("failed_tests")
            .cloned()
            .unwrap_or_else(|| json!([]));
        self.correction = Some(json!({
            "retry": self.retries.repairs - u8::from(self.continued),
            "earlier_failures": self.failures,
            "prior": prior,
            "reason": sheet.meter.reason,
            "review_rejection": matches!(step, Step::Review(_)).then_some(&sheet.meter.reason),
            "review_summary": details["review_summary"],
            "patch_error": details["patch_error"],
            "checks": sheet.meter.checks,
            "probe_output": probe_output,
            "check_diagnostic": details["check_diagnostic"],
            "failed_tests": failed_tests,
            "failed_guard": details["failed_guard"],
        }));
        Some(revise)
    }

    pub(super) fn prepare_repair(&mut self, proof: &mut Proof) {
        if let Some(approved) = &self.approved_proof {
            assert_eq!(proof.claim, approved.claim);
            assert_eq!(proof.failure, approved.failure);
            proof.judge_reasons.clone_from(&approved.judge_reasons);
        }
        if !self.failures.is_empty() {
            assert!(self.retries.known);
            assert!(self.correction.is_none());
            let approved = self.approved_patch.take();
            let prior = approved.map(|diff| json!({"approved_patch":diff}));
            self.correction = Some(json!({"earlier_failures":self.failures,"prior":prior}));
        }
    }
}

impl Round {
    pub(super) fn changed(
        &mut self,
        step: &Step,
        reply: &mut Reply,
        sheet: &mut Sheet,
    ) -> Option<Vec<String>> {
        let paths = |patches: Vec<Patch>| patches.into_iter().map(|patch| patch.path).collect();
        if let Step::Publish(candidate) = step {
            return self.snapshot.changes(&self.plan, candidate).map(paths);
        }
        let (Step::Repair(_), Reply::Repair(Some(edit))) = (step, &*reply) else {
            return None;
        };
        let patches = self.snapshot.patched(&self.plan, edit)?;
        assert!(!patches.is_empty());
        assert!(patches.len() <= self.plan.max_files);
        assert!(self.next.attempts.approved_proof.is_some());
        let digest = patch_digest(&patches);
        if self.next.attempts.failed_edit_hashes.contains(&digest) {
            sheet.meter.reason = Some("duplicate_edit".into());
            let message = "proposed edit matches a prior failed attempt; try a different fix";
            sheet.correction = Some(json!({"patch_error":message}));
            *reply = Reply::Repair(None);
            return None;
        }
        self.next.attempts.author = sheet.meter.model.clone();
        self.next.attempts.last_edit_hash = Some(digest);
        Some(paths(patches))
    }
}

fn patch_digest(patches: &[Patch]) -> String {
    use sha2::{Digest, Sha256};
    assert!(patches.len() <= learning::FILES_PER_REPAIR);
    assert!(patches.iter().all(|p| p.contents.len() <= SOURCE_BYTES_MAX));
    let mut hash = Sha256::new();
    for patch in patches {
        hash.update(patch.path.as_bytes());
        hash.update(b"\0");
        hash.update(normalized_text(&patch.contents).as_bytes());
        hash.update(b"\0");
    }
    format!("{:x}", hash.finalize())
}
