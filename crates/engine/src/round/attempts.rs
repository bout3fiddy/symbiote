use super::*;
use crate::mutant;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use symbiote_core::Retries;

const FAILURES_MAX: usize = 8;

#[derive(Default)]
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
    last_sibling_seed: Option<SiblingSeed>,
    pub(super) consumed_seed: Option<u64>,
    pub(super) approval: Option<Meter>,
    approved_patch: Option<String>,
    pub(super) thread: Option<(String, Value)>,
    panel: Vec<(String, Value)>,
    continued: bool,
    resumed_proven: Option<String>,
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
        assert!(self.resumed_proven.is_none());
        assert_eq!(self.retries.repairs, 0);
        self.retries.known = true;
        self.resumed_proven = Some(known.fingerprint);
        self.approval = known.approval;
        self.approved_patch = known.patch.filter(|diff| !diff.is_empty());
        for failure in &known.failures {
            self.remember(failure);
        }
    }

    pub(super) fn replace_known(&mut self) -> Option<String> {
        assert!(self.approved_proof.is_none());
        let known = self.resumed_proven.take()?;
        assert_eq!(self.retries.repairs, 0);
        self.approval = None;
        self.failures.clear();
        Some(known)
    }

    fn remember(&mut self, failure: &str) {
        let failure = clipped(failure, state::PROVEN_FAILURE_BYTES_MAX);
        if !failure.is_empty() && !self.failures.contains(&failure) {
            self.failures.push(failure);
        }
        let excess = self.failures.len().saturating_sub(FAILURES_MAX);
        self.failures.drain(..excess);
        assert!(excess <= 1);
        assert!(self.failures.len() <= FAILURES_MAX);
    }

    pub(super) fn meter(&mut self, step: &Step, state: &State, plan: &Plan) -> Meter {
        assert!(!matches!(step, Step::Stop(_) | Step::Publish(_)));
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
        Meter {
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
        result: &mut Result<Reply>,
        meter: &mut Meter,
        plan: &Plan,
    ) {
        if matches!(step, Step::Hunt) && matches!(result, Ok(Reply::Hunt(Some(_)))) {
            self.finder = meter.model.clone();
        }
        if matches!(step, Step::Prove(_)) {
            self.recording.clone_from(&meter.recording);
        }
        if matches!(step, Step::Hunt | Step::Repair(_)) {
            self.thread = meter.thread.take().filter(|_| !self.continued);
        }
        if matches!(step, Step::Review(_)) {
            self.panel = std::mem::take(&mut meter.panel);
        }
        if matches!(step, Step::Review(_))
            && matches!(result, Ok(Reply::Review(true)))
            && let Some(seed) = self.last_sibling_seed.as_mut()
        {
            if seed.rule_id.is_none() {
                seed.rule_id = meter.rule_id.clone();
            }
            if seed.summary.is_none() {
                seed.summary = meter
                    .summary
                    .as_deref()
                    .map(|s| clipped(s, state::SIBLING_SUMMARY_BYTES_MAX));
            }
        }
        if let (Step::Judge(proof), Ok(Reply::Judge(true))) = (step, &result) {
            assert!(self.approved_proof.is_none());
            assert!(self.author.is_none());
            let mut proof = proof.clone();
            proof.judge_reasons = std::mem::take(&mut meter.judge_summaries);
            self.approved_proof = Some(proof);
        }
        if result.as_ref().is_ok_and(Reply::repair_failed) {
            self.failure(step, meter)
        }
        if let Ok(Reply::Hunt(Some(claim))) = result
            && let Some(other) = plan
                .blocked
                .get(&journal::fingerprint(&plan.target, &claim.probe))
        {
            meter.reason = Some(format!("same_as_{other}"));
            *result = Ok(Reply::KnownFinding);
        }
    }

    fn failure(&mut self, step: &Step, meter: &mut Meter) {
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
        let detail = meter.correction.as_ref().and_then(detail).map(|v| match v {
            Value::String(text) => text,
            other => other.to_string(),
        });
        if let Some(failure) = detail.or(meter.summary.take()).or(meter.reason.clone()) {
            self.remember(&failure);
            meter.summary = self.failures.last().cloned();
        }
    }

    pub(super) fn retry(
        &mut self,
        step: &Step,
        result: &Result<Reply>,
        meter: &Meter,
    ) -> Option<Step> {
        let revise = self.retries.correction(step, result.as_ref().ok()?)?;
        assert!(self.correction.is_none());
        assert_eq!(matches!(revise, Step::Hunt), matches!(step, Step::Prove(_)));
        if matches!(revise, Step::Repair(_)) {
            assert!(self.approved_proof.is_some());
        }
        let details = meter.correction.as_ref().unwrap_or(&Value::Null);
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
            "reason": meter.reason,
            "review_rejection": matches!(step, Step::Review(_)).then_some(&meter.reason),
            "review_summary": details["review_summary"],
            "patch_error": details["patch_error"],
            "checks": meter.checks,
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
            assert!(self.resumed_proven.is_some());
            assert!(self.correction.is_none());
            let approved = self.approved_patch.take();
            let prior = approved.map(|diff| json!({"approved_patch":diff}));
            self.correction = Some(json!({"earlier_failures":self.failures,"prior":prior}));
        }
    }

    pub(super) fn finish(
        mut self,
        state: &mut State,
        ticket: &Ticket,
        plan: &Plan,
        outcome: Outcome,
    ) {
        assert_eq!(plan.base, ticket.base);
        assert_eq!(plan.target, ticket.target);
        assert!(self.consumed_seed.is_none() || self.resumed_proven.is_none());
        let runtime = plan.recipe.runtime;
        if let Some(seed) = self.consumed_seed
            && outcome != Outcome::Interrupted
        {
            state.clear_sim_claim(seed);
        }
        if let Some(proof) = self.approved_proof {
            let fp = journal::claim_fingerprint(
                &plan.target,
                &proof.claim.probe,
                proof.claim.existing.as_deref(),
                &proof.claim.title,
            );
            if matches!(
                outcome,
                Outcome::NoRepair | Outcome::Regression | Outcome::Rejected
            ) {
                state.record_proven(state::ProvenBug {
                    id: ticket.id,
                    base: plan.base.clone(),
                    runtime,
                    target: plan.target.clone(),
                    title: proof.claim.title,
                    fingerprint: fp,
                    attempts: state::PROVEN_ATTEMPT,
                    last_failure: self.failures.pop(),
                });
            } else if matches!(
                outcome,
                Outcome::Ready | Outcome::Landed | Outcome::Unproven | Outcome::Refuted
            ) {
                state.clear_proven(&fp);
            }
        } else if let Some(fp) = self.resumed_proven
            && !matches!(outcome, Outcome::Interrupted | Outcome::Stale)
        {
            state.clear_proven(&fp);
        }
        if matches!(outcome, Outcome::Ready | Outcome::Landed)
            && let Some(seed) = self.last_sibling_seed
        {
            assert_eq!(seed.source_target, ticket.target);
            assert!(ticket.proposal.is_some());
            state.record_sibling_seed(seed);
        }
    }
}

impl Round {
    pub(super) fn patch(
        &mut self,
        step: &Step,
        result: &mut Result<Reply>,
        meter: &mut Meter,
    ) -> Option<Vec<String>> {
        let (Step::Repair(proof), Ok(Reply::Repair(Some(edit)))) = (step, &result) else {
            return None;
        };
        let patches = self.snapshot.patched(&self.plan, edit)?;
        assert!(!patches.is_empty());
        assert!(patches.len() <= self.plan.max_files);
        assert!(self.attempts.approved_proof.is_some());
        let digest = patch_digest(&patches);
        if self.attempts.failed_edit_hashes.contains(&digest) {
            meter.reason = Some("duplicate_edit".into());
            let message = "proposed edit matches a prior failed attempt; try a different fix";
            meter.correction = Some(json!({"patch_error":message}));
            *result = Ok(Reply::Repair(None));
            return None;
        }
        self.attempts.author = meter.model.clone();
        self.attempts.last_edit_hash = Some(digest);
        self.attempts.last_sibling_seed = Some(SiblingSeed {
            source_target: self.plan.target.clone(),
            title: proof.claim.title.clone(),
            rule_id: None,
            summary: edit
                .invariant
                .as_deref()
                .map(|s| clipped(s, state::SIBLING_SUMMARY_BYTES_MAX)),
            lens: self.plan.lens,
            symbols: self.symbols(&patches),
        });
        Some(patches.into_iter().map(|p| p.path).collect())
    }

    fn symbols(&self, patches: &[Patch]) -> Vec<String> {
        let mut symbols = Vec::new();
        for patch in patches {
            let path = self.snapshot.path().join(&patch.path);
            if let Ok(bytes) = bounded(&path, SOURCE_BYTES_MAX)
                && let Ok(original) = String::from_utf8(bytes)
            {
                let names = mutant::extract_diff_symbols(
                    &original,
                    &patch.contents,
                    state::SIBLING_SYMBOLS_MAX,
                );
                for name in names {
                    if !symbols.contains(&name) && symbols.len() < state::SIBLING_SYMBOLS_MAX {
                        symbols.push(name);
                    }
                }
            }
        }
        assert!(symbols.len() <= state::SIBLING_SYMBOLS_MAX);
        assert_eq!(symbols.iter().collect::<BTreeSet<_>>().len(), symbols.len());
        symbols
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
        hash.update(mutant::normalized_text(&patch.contents).as_bytes());
        hash.update(b"\0");
    }
    format!("{:x}", hash.finalize())
}
