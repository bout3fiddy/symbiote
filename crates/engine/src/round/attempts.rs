use super::case::{Case, patch};
use super::*;
use crate::Shown;
use std::collections::BTreeSet;
use symbiote_core::{Edit, Retries};

const PARTED: &str = "This patch was written for the bugs in prior.repaired. It has not been \
    confirmed for the bugs now in evidence.";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempts {
    pub(super) retries: Retries,
    correction: Option<Value>,
    #[serde(default, rename = "failures")]
    case: Case,
    author: Option<String>,
    approved_proof: Option<Proof>,
    failed_edit_hashes: BTreeSet<String>,
    last_edit_hash: Option<String>,
    pub(super) approval: Option<Sheet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_failure: Option<String>,
    approved_patch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    passed: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) is_renewed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) proves_again: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) held: Option<String>,
}

impl Attempts {
    pub(super) fn judge_anew(&mut self, step: &Step) {
        let Step::Judge(proof) = step else {
            return;
        };
        assert!(!proof.failure.is_empty());
        let earlier = self.approved_failure.take();
        if earlier.is_some_and(|earlier| earlier != proof.failure) {
            self.approval = None;
        }
    }

    pub(super) fn writer(&self, kind: Kind) -> String {
        assert!(matches!(kind, Kind::Proof | Kind::Fix));
        let author = self.author.clone().filter(|_| kind == Kind::Fix);
        assert!(author.as_ref().is_none_or(|model| !model.is_empty()));
        author.unwrap_or(SYMBIOTE.into())
    }

    pub(super) fn sheet(&mut self, step: &Step, finders: Vec<String>) -> Sheet {
        assert!(!matches!(step, Step::Stop(_)));
        assert!(self.correction.is_none() || matches!(step, Step::Hunt | Step::Repair(_)));
        let told = self.correction.as_ref();
        let is_refused = told.is_some_and(|told| told["review_summary"].is_array());
        let exclude_models = match step {
            Step::Find | Step::Judge(_) | Step::Review(_) => finders,
            Step::Hunt if is_refused => finders,
            _ => vec![],
        };
        assert!(exclude_models.iter().all(|model| !model.is_empty()));
        if let (Step::Review(_), Some(author)) = (step, &self.author) {
            assert!(exclude_models.contains(author));
        }
        let mut correction = self.correction.take();
        let is_told = correction.is_some() || matches!(step, Step::Repair(_));
        if is_told && !self.case.is_empty() {
            self.case.tell(correction.get_or_insert_with(|| json!({})));
        }
        let tests = match step {
            Step::Review(_) => self.case.tests(),
            _ => vec![],
        };
        Sheet {
            correction,
            tests,
            exclude_models,
            passed: std::mem::take(&mut self.passed),
            proves_again: self.proves_again,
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
            (self.approval, self.approved_patch) = (None, None);
            self.case = Case::default();
        }
        if let (Step::Judge(proof), Reply::Judge(true)) = (step, &*reply) {
            assert!(self.approved_proof.is_none());
            assert!(self.author.is_none());
            let mut proof = proof.clone();
            proof.judge_reasons = std::mem::take(&mut sheet.judge_summaries);
            proof.ways.clone_from(&sheet.meter.ways);
            self.approved_proof = Some(proof);
        }
        if reply.repair_failed() {
            self.failure(step, sheet)
        }
        if matches!(step, Step::Verify(_)) {
            self.passed = std::mem::take(&mut sheet.passed);
            (self.held, self.proves_again) = (None, sheet.proves_again);
        }
        let target = sheet.target.as_ref().unwrap_or(&plan.target);
        if let Reply::Hunt(Some(claim)) = reply
            && let Some(other) = plan
                .blocked
                .get(&journal::fingerprint(target, &claim.probe))
        {
            sheet.meter.reason = Some(format!("same_as_{other}"));
            sheet.meter.summary = Some(claim.title.clone());
            *reply = Reply::KnownFinding;
        }
    }

    fn failure(&mut self, step: &Step, sheet: &mut Sheet) {
        if matches!(step, Step::Verify(_) | Step::Review(_))
            && let Some(h) = self.last_edit_hash.take()
        {
            let inserted = self.failed_edit_hashes.insert(h);
            assert!(inserted);
        }
        let detail = |c: &Value| {
            let told = ["patch_error", "check_diagnostic", "probe"].map(|key| c.get(key).cloned());
            told.into_iter().flatten().find(|value| !value.is_null())
        };
        let told = sheet.correction.as_ref();
        let guard = told.and_then(|told| told["failed_guard"]["title"].as_str());
        let guard = guard.map(|title| format!("It broke an earlier repair: {title}"));
        let detail = told.and_then(detail).map(|v| match v {
            Value::String(text) => text,
            other => other.to_string(),
        });
        let detail = detail.or(sheet.meter.summary.take());
        let detail = detail.or(sheet.meter.reason.clone().filter(|_| guard.is_none()));
        let told = [guard, detail].into_iter().flatten();
        let told = Vec::from_iter(told.filter(|told| !told.is_empty()));
        if !told.is_empty() {
            let mut shown = sheet.shown.remove(&0).unwrap_or_default();
            if let Step::Verify(fix) | Step::Review(fix) = step {
                shown.patch = patch(&fix.edit);
            }
            sheet.meter.summary = Some(self.case.remember(&told.join("\n"), shown));
        }
    }

    pub(super) fn retry(&mut self, step: &Step, reply: &Reply, sheet: &Sheet) -> Option<Step> {
        if sheet.is_gone {
            assert!(reply.repair_failed());
            return Some(Step::Stop(Outcome::Stale));
        }
        let revise = self.retries.correction(step, reply)?;
        assert!(self.correction.is_none());
        let is_test = matches!(step, Step::Prove(_) | Step::Judge(_));
        assert_eq!(matches!(revise, Step::Hunt), is_test);
        if matches!(revise, Step::Repair(_)) {
            assert!(self.approved_proof.is_some());
            assert_eq!(revise.severity(), step.severity());
            assert!(self.retries.repairs > 0);
            assert!(self.retries.repairs < revise.severity().rounds());
        }
        let details = sheet.correction.as_ref().unwrap_or(&Value::Null);
        let prior = match step {
            Step::Prove(_) | Step::Judge(_) => json!({"repair_probe":step.claim()}),
            Step::Review(candidate) | Step::Verify(candidate) => prior(candidate),
            _ => json!({"invalid_edit":true}),
        };
        let probe_output = if details.is_object() {
            &details["probe"]
        } else {
            details
        };
        let empty = json!([]);
        let failed_tests = details.get("failed_tests").unwrap_or(&empty);
        self.correction = Some(json!({
            "retry": self.retries.repairs,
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
        if matches!(step, Step::Review(_)) {
            self.regroup();
        }
        Some(revise)
    }

    pub(super) fn untested(&mut self, fix: &Candidate, why: &str) {
        assert!(!why.is_empty());
        assert!(self.correction.is_none());
        self.held = None;
        let prior = prior(fix);
        let retry = self.retries.repairs;
        self.correction = Some(json!({"retry":retry,"patch_error":why,"prior":prior}));
    }

    pub(super) fn part(&mut self, whole: &Candidate) {
        assert!(!whole.proof.rest.is_empty());
        self.correction = None;
        self.untested(whole, PARTED);
        assert!(self.correction.is_some());
    }

    pub(super) fn regroup(&mut self) {
        if let Some(told) = &mut self.correction {
            assert!(told.is_object());
            told["returned"] = json!(true);
        }
    }

    pub(super) fn case_bytes(&self) -> usize {
        if self.case.is_empty() {
            return 0;
        }
        json!(self.case).to_string().len()
    }

    pub(super) fn returned(
        &mut self,
        own: Option<&Edit>,
        (key, why): (&str, &[&str]),
        shown: Shown,
    ) {
        assert!(!key.is_empty());
        assert!(why.iter().all(|why| !why.is_empty()));
        self.case.remember(&why.join(" | "), shown);
        let prior = own.map(|edit| json!({"replace_patch": edit}));
        self.correction = Some(json!({"retry":self.retries.repairs,"prior":prior,key:why}));
    }

    pub(super) fn drafted(&mut self, failed: usize) {
        assert!(failed <= journal::STAGES_MAX);
        let all = usize::from(self.retries.repairs) + failed;
        let all = all.min(usize::from(symbiote_core::REPAIRS_MAX));
        self.retries.repairs = u8::try_from(all).expect("few repairs");
        assert!(self.retries.repairs <= symbiote_core::REPAIRS_MAX);
    }

    pub(super) fn takes_over(&mut self, author: Option<&String>, proof: &Proof) {
        assert!(author.is_none_or(|model| !model.is_empty()));
        self.refresh(proof);
        (self.author, self.correction) = (author.cloned(), None);
    }

    pub(super) fn reprove(
        &mut self,
        step: &mut Step,
        reply: &Reply,
        sheet: &mut Sheet,
    ) -> Result<bool> {
        assert!(sheet.separated || sheet.changed_proofs.is_none());
        if !sheet.separated || reply.repair_failed() {
            sheet.proves_again |= sheet.separated;
            return Ok(false);
        }
        let (Step::Verify(fix), Some(probes)) = (step, &sheet.reproved) else {
            return Ok(false);
        };
        assert!(self.proves_again);
        let why = symbiote_core::reproduced(probes).context("missing proof")?;
        let rest = sheet.changed_proofs.as_deref().context("missing proofs")?;
        if why == fix.proof.failure && rest.is_empty() {
            return Ok(false);
        }
        why.clone_into(&mut fix.proof.failure);
        list::refresh(fix, rest)?;
        self.refresh(&fix.proof);
        Ok(true)
    }

    fn refresh(&mut self, proof: &Proof) {
        assert!(!proof.failure.is_empty());
        let approved = self.approved_proof.as_mut().expect("a proven bug");
        assert_eq!(approved.claim, proof.claim);
        approved.failure.clone_from(&proof.failure);
    }

    pub(super) fn prepare_repair(&mut self, proof: &mut Proof) {
        if let Some(approved) = &self.approved_proof {
            assert_eq!(proof.claim, approved.claim);
            assert_eq!(proof.failure, approved.failure);
            proof.judge_reasons.clone_from(&approved.judge_reasons);
            proof.ways.clone_from(&approved.ways);
        }
        if !self.case.is_empty() {
            assert!(self.correction.is_none());
            let approved = self.approved_patch.take();
            self.correction = approved.map(|diff| json!({"prior":{"approved_patch":diff}}));
        }
    }
}

impl Round {
    pub(super) fn resume(&mut self, known: Known) {
        let refused = known.refused.iter();
        let refused = refused.filter_map(|edit| self.snapshot.patched(&self.plan, edit));
        let refused: BTreeSet<_> = refused
            .map(|patches: Vec<_>| patch_digest(&patches))
            .collect();
        let attempts = &mut self.next.attempts;
        assert!(attempts.failed_edit_hashes.is_empty());
        assert!(refused.len() <= known.refused.len());
        attempts.failed_edit_hashes = refused;
        assert!(!attempts.retries.known);
        assert_eq!(attempts.retries.repairs, 0);
        attempts.retries.known = true;
        attempts.approval = known.approval;
        attempts.approved_failure = known.failure;
        attempts.approved_patch = known.patch.filter(|diff| !diff.is_empty());
        attempts.case = known.case;
    }

    pub(super) fn changed(
        &mut self,
        step: &Step,
        reply: &mut Reply,
        sheet: &mut Sheet,
    ) -> Option<Vec<String>> {
        if let Step::Publish(candidate) = step {
            return self
                .snapshot
                .patched(&self.plan, &candidate.edit)
                .map(|patches| self.snapshot.changed(&patches));
        }
        let (Step::Repair(_), Reply::Repair(Some(edit))) = (step, &*reply) else {
            return None;
        };
        let patches = self.snapshot.patched(&self.plan, edit)?;
        assert!(!patches.is_empty());
        assert!(patches.len() <= self.plan.files_max(edit.bugs()));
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
        Some(self.snapshot.changed(&patches))
    }
}

fn prior(fix: &Candidate) -> Value {
    let rest = fix.proof.rest.iter().map(|one| &one.proof.claim);
    let all = std::iter::once(&fix.proof.claim).chain(rest);
    let titles = Vec::from_iter(all.map(|claim| &claim.title));
    let mut prior = json!({"replace_patch": fix.edit});
    if titles.len() > 1 {
        prior["repaired"] = json!(titles);
    }
    assert!(!titles.is_empty());
    assert_eq!(prior["repaired"].is_null(), fix.proof.rest.is_empty());
    prior
}

fn patch_digest(patches: &[Patch]) -> String {
    use sha2::{Digest, Sha256};
    assert!(patches.len() <= learning::FILES_PER_REPAIR);
    assert!(patches.iter().all(|p| p.contents.len() <= SOURCE_BYTES_MAX));
    let mut hash = Sha256::new();
    let mut patches = Vec::from_iter(patches);
    patches.sort_by_key(|patch| &patch.path);
    assert!(patches.windows(2).all(|two| two[0].path < two[1].path));
    for patch in patches {
        hash.update(patch.path.as_bytes());
        hash.update(b"\0");
        hash.update((patch.contents.len() as u64).to_le_bytes());
        hash.update(patch.contents.as_bytes());
    }
    format!("{:x}", hash.finalize())
}
