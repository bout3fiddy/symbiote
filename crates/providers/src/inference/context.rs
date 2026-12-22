use super::{
    FIXER, HUNT_TURNS_MAX, HUNTER, JUDGE_TURNS_MAX, MAX_TOKENS_HUNT_REPAIR, MAX_TOKENS_MEND,
    MAX_TOKENS_PANEL, MEND_TURNS_MAX, REPAIR_TURNS_MAX, REVIEW_TURNS_MAX, SECOND, tools::page,
};
use crate::triage::Triage;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use symbiote_core::triage::{RepairTier, route_repair, select_context_and_effort};
use symbiote_core::{Proof, Step};
use symbiote_engine::{Meter, Plan, Snapshot};

const COMPANION_CHARS_MAX: usize = 64000;

pub(super) struct Stage<'a> {
    pub id: &'a str,
    pub message: Value,
    pub turns: usize,
    pub tokens: u32,
}

pub(super) fn prepare<'a>(
    step: &Step,
    plan: &'a Plan,
    meter: &mut Meter,
    triage: &mut impl Triage,
    is_mend: bool,
) -> Result<Stage<'a>> {
    if matches!(step, Step::Hunt) && plan.hunter_model.as_ref().is_some_and(String::is_empty) {
        bail!("missing hunter model");
    }
    let (id, system, evidence, max_turns, max_tokens) = match step {
        Step::Hunt => (
            plan.hunter_model.as_deref().unwrap_or(HUNTER),
            if is_mend {
                include_str!("../../prompts/hunt_mend.txt")
            } else {
                match plan.lens {
                    symbiote_core::Lens::Break => include_str!("../../prompts/hunt_break.txt"),
                    symbiote_core::Lens::Guards => include_str!("../../prompts/hunt_guards.txt"),
                }
            },
            Value::Null,
            if is_mend {
                MEND_TURNS_MAX
            } else {
                HUNT_TURNS_MAX
            },
            if is_mend {
                MAX_TOKENS_MEND
            } else {
                MAX_TOKENS_HUNT_REPAIR
            },
        ),
        Step::Judge(proof) => (
            "",
            include_str!("../../prompts/judge.txt"),
            json!(proof),
            JUDGE_TURNS_MAX,
            MAX_TOKENS_PANEL,
        ),
        Step::Repair(proof) => (
            writer(plan, proof, triage, meter),
            include_str!("../../prompts/repair.txt"),
            json!(proof),
            REPAIR_TURNS_MAX,
            MAX_TOKENS_HUNT_REPAIR,
        ),
        Step::Review(candidate) => (
            "",
            include_str!("../../prompts/review.txt"),
            json!(candidate),
            REVIEW_TURNS_MAX,
            MAX_TOKENS_PANEL,
        ),
        _ => bail!("invalid inference stage"),
    };

    assert!(!system.is_empty());
    assert_eq!(
        id.is_empty(),
        matches!(step, Step::Judge(_) | Step::Review(_))
    );
    let message = message(step, plan, system, evidence, meter);
    Ok(Stage {
        id,
        message,
        turns: max_turns,
        tokens: max_tokens,
    })
}

fn writer(plan: &Plan, proof: &Proof, triage: &mut impl Triage, meter: &Meter) -> &'static str {
    let is_retry = meter.correction.as_ref().is_some_and(|c| {
        c.get("prior").is_some()
            || c.get("quick_check").is_some()
            || c.get("triage_veto").is_some()
            || c.get("triage_escalate").is_some()
    });
    let escalated = !is_retry
        && meter.model.is_none()
        && triage
            .score_repair(&plan.target, &proof.claim.title, None)
            .is_some_and(|(c, s)| route_repair(c, s) == RepairTier::Heavy);
    let alternate_first =
        escalated || plan.lens == symbiote_core::Lens::Guards || plan.advice.prior_rules.len() >= 2;
    let writer = if alternate_first {
        if is_retry { FIXER } else { SECOND }
    } else if is_retry {
        SECOND
    } else {
        FIXER
    };

    assert_ne!(FIXER, SECOND);
    assert_eq!(writer == FIXER, alternate_first == is_retry);
    writer
}

fn message(step: &Step, plan: &Plan, system: &str, evidence: Value, meter: &mut Meter) -> Value {
    let existing = match step {
        Step::Judge(p) | Step::Repair(p) => p.claim.existing.is_some(),
        Step::Review(c) => c.proof.claim.existing.is_some(),
        _ => false,
    };
    let stage_instructions = format!(
        "{system}\nprobe_format\n{}",
        if existing {
            "The probe is the original tracked test file. Its named test failed three times on \
                the unchanged revision. Treat the assertions as fixed. Preserve all supported \
                behavior and reject changes that drop features, suppress failures or special-case \
                the test."
        } else {
            plan.recipe.runtime.probe_format()
        }
    );
    let mut stage = json!({
        "instructions": stage_instructions,
        "guidance": plan.advice,
        "evidence": evidence,
        "correction": meter.correction.take(),
    });
    if let Step::Repair(proof) = step
        && !proof.judge_reasons.is_empty()
        && let Some(obj) = stage.as_object_mut()
    {
        obj.insert("judge_reasons".into(), json!(proof.judge_reasons));
    }
    if matches!(step, Step::Review(_))
        && let Some(warning) = meter.mutant_warning.as_deref()
        && let Some(obj) = stage.as_object_mut()
    {
        obj.insert("mutant_warning".into(), json!(warning));
    }

    assert_eq!(stage["evidence"].is_null(), matches!(step, Step::Hunt));
    assert!(meter.correction.is_none());
    stage
}

pub(super) fn companions(
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    triage: &mut impl Triage,
) -> Result<(Vec<Value>, bool)> {
    let mut low_first_turn = false;
    let mut companion_order: Vec<usize> = (0..snapshot.companions.len()).collect();
    if matches!(step, Step::Hunt) && !snapshot.companions.is_empty() {
        let pairs: Vec<(usize, &str)> = snapshot
            .companions
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.path.as_str()))
            .collect();
        if let Some((scores, synth)) = triage.rank_companions(&plan.target, &pairs) {
            let (ranked, high) =
                select_context_and_effort(&scores, snapshot.companions.len(), synth);
            if !ranked.is_empty() {
                let mut seen = std::collections::BTreeSet::new();
                let mut ordered = Vec::with_capacity(snapshot.companions.len());
                for idx in ranked {
                    if idx < snapshot.companions.len() && seen.insert(idx) {
                        ordered.push(idx);
                    }
                }
                for idx in 0..snapshot.companions.len() {
                    if seen.insert(idx) {
                        ordered.push(idx);
                    }
                }
                companion_order = ordered;
            }
            low_first_turn = !high;
        }
    }
    let companions = companion_order
        .iter()
        .map(|&idx| {
            let c = &snapshot.companions[idx];
            let excerpt: String = page(&c.source, 0)?
                .chars()
                .take(COMPANION_CHARS_MAX / snapshot.companions.len().max(1))
                .collect();
            let next_byte = excerpt.len();
            Ok(json!({
                "slot": c.slot,
                "path": c.path,
                "size": c.source.len(),
                "next_byte": next_byte,
                "source": excerpt,
            }))
        })
        .collect::<Result<Vec<_>>>()?;

    assert_eq!(companions.len(), snapshot.companions.len());
    assert!(!low_first_turn || matches!(step, Step::Hunt));
    Ok((companions, low_first_turn))
}

pub(super) fn prefix(plan: &Plan, snapshot: &Snapshot, companions: Vec<Value>) -> Result<String> {
    let editable_slots: Vec<usize> = plan
        .context
        .iter()
        .enumerate()
        .filter(|(_, p)| plan.editable.contains_key(p.as_str()))
        .map(|(i, _)| i)
        .collect();
    let hardening_slots: Vec<usize> = plan
        .context
        .iter()
        .enumerate()
        .filter(|(_, p)| plan.hardening.contains_key(p.as_str()))
        .map(|(i, _)| i)
        .collect();
    let source_page = page(&snapshot.source, 0)?;
    let mut prefix_val = json!({
        "path": plan.target,
        "probe_path": snapshot.probe_path,
        "runtime": plan.recipe.runtime,
        "project_probe_format": plan.recipe.probe_format,
        "package": snapshot.package,
        "source": source_page,
        "source_size": snapshot.source.len(),
        "source_next_byte": source_page.len(),
        "companions": companions,
        "neighbor": snapshot.neighbor.as_deref().map(|s| page(s, 0)).transpose()?,
        "catalog": plan.context.iter().enumerate().collect::<Vec<_>>(),
        "max_files": plan.max_files,
        "editable_slots": editable_slots,
        "hardening_slots": hardening_slots,
    });
    if let Some(diff) = &plan.change_diff
        && let Some(obj) = prefix_val.as_object_mut()
    {
        obj.insert("change_diff".into(), json!(diff));
    }
    if let Some(focus) = &plan.area_focus
        && let Some(obj) = prefix_val.as_object_mut()
    {
        obj.insert("area_focus".into(), json!(focus));
    }
    if !snapshot.repo_docs.is_empty()
        && let Some(obj) = prefix_val.as_object_mut()
    {
        let docs: Vec<Value> = snapshot
            .repo_docs
            .iter()
            .map(|(path, text)| json!({"path": path, "excerpt": text}))
            .collect();
        obj.insert("repo_docs".into(), json!(docs));
    }

    assert!(source_page.len() <= snapshot.source.len());
    assert!(editable_slots.len() <= plan.context.len());
    assert!(hardening_slots.len() <= plan.context.len());
    Ok(prefix_val.to_string())
}
