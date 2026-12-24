use super::{ERGO, HUNTER, tools::page};
use crate::catalog::{author, resolve};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use symbiote_core::{Lens, Step, knobs::Writer};
use symbiote_engine::{Meter, Plan, Snapshot};

const COMPANION_CHARS_MAX: usize = 64000;

pub(super) fn prepare<'a>(
    step: &Step,
    plan: &'a Plan,
    meter: &mut Meter,
    is_mend: bool,
) -> Result<(&'a str, Value)> {
    if matches!(step, Step::Hunt) && plan.hunter_model.as_ref().is_some_and(String::is_empty) {
        bail!("missing hunter model");
    }
    let spare = if is_mend { ERGO } else { HUNTER };
    let (id, system, evidence) = match step {
        Step::Hunt => (
            plan.hunter_model.as_deref().unwrap_or(spare),
            if is_mend {
                include_str!("../../prompts/hunt_mend.txt")
            } else {
                hunting(plan.lens)
            },
            Value::Null,
        ),
        Step::Judge(proof) => ("", include_str!("../../prompts/judge.txt"), json!(proof)),
        Step::Repair(proof) => (
            writer(plan.knobs.writers, meter),
            include_str!("../../prompts/repair.txt"),
            json!(proof),
        ),
        Step::Review(candidate) => (
            "",
            include_str!("../../prompts/review.txt"),
            json!(candidate),
        ),
        _ => bail!("invalid inference stage"),
    };

    assert!(!system.is_empty());
    assert_eq!(
        id.is_empty(),
        matches!(step, Step::Judge(_) | Step::Review(_))
    );
    Ok((id, message(step, plan, system, evidence, meter)))
}

fn hunting(lens: Lens) -> &'static str {
    match lens {
        Lens::Break => include_str!("../../prompts/hunt_break.txt"),
        Lens::Guards => include_str!("../../prompts/hunt_guards.txt"),
    }
}

pub(super) fn hunt(plan: &Plan, lens: Lens, meter: &mut Meter) -> Value {
    assert_ne!(plan.lens, lens);
    let mut stage = message(&Step::Hunt, plan, hunting(lens), Value::Null, meter);
    assert!(stage["correction"].is_null());
    stage["guidance"]["covered_notes"] = Value::Null;
    stage
}

fn writer(writers: [Writer; 2], meter: &Meter) -> &'static str {
    if let Some((writer, _)) = &meter.thread {
        return resolve(writer).expect("registered writer").id;
    }
    let retries = meter.correction.as_ref().and_then(|c| c["retry"].as_u64());
    let writer = author(writers[usize::from(retries.unwrap_or(0) > 0)]);
    assert_ne!(writers[0], writers[1]);
    assert!(resolve(writer).is_some());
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
    if let Some(undo) = &plan.undo {
        let told = "The maintainer has the merged fix for this bug taken out, so the source is \
            shown without it. Write or approve only a fix that does better. Their reason:";
        stage["request"] = json!(format!("{told} {}", undo.why));
    }
    if let Step::Repair(proof) = step {
        stage["editable_slots"] = json!(slots(plan, &plan.editable));
        if let Some(calls) = meter.recording.take() {
            let about = include_str!("../../prompts/recording.txt");
            stage["recording"] = json!({"about": about, "calls": calls});
        }
        stage["hardening_slots"] = json!(slots(plan, &plan.hardening));
        if !proof.judge_reasons.is_empty() {
            stage["judge_reasons"] = json!(proof.judge_reasons);
        }
    }

    assert_eq!(stage["evidence"].is_null(), matches!(step, Step::Hunt));
    assert!(meter.correction.is_none());
    assert!(meter.recording.is_none());
    stage
}

fn companions(snapshot: &Snapshot) -> Result<Vec<Value>> {
    let share = COMPANION_CHARS_MAX / snapshot.companions.len().max(1);
    let companions = snapshot
        .companions
        .iter()
        .map(|c| {
            let excerpt: String = page(&c.source, 0)?.chars().take(share).collect();
            let next_byte = excerpt.len();
            Ok(json!({
                "path": c.path,
                "size": c.source.len(),
                "next_byte": next_byte,
                "source": excerpt,
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    assert!(share <= COMPANION_CHARS_MAX);
    assert_eq!(companions.len(), snapshot.companions.len());
    Ok(companions)
}

fn slots(plan: &Plan, chosen: &BTreeMap<String, String>) -> Vec<usize> {
    let paths = plan.context.iter().enumerate();
    let picked = paths.filter(|(_, path)| chosen.contains_key(*path));
    let slots: Vec<usize> = picked.map(|(slot, _)| slot).collect();
    assert!(slots.len() <= plan.context.len());
    assert!(slots.len() <= chosen.len());
    slots
}

pub(super) fn catalog(plan: &Plan) -> BTreeMap<&str, String> {
    let mut folders = BTreeMap::<&str, String>::new();
    for (slot, path) in plan.context.iter().enumerate() {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        assert!(!name.is_empty() && !name.contains('/'));
        let files = folders.entry(folder).or_default();
        let gap = if files.is_empty() { "" } else { " " };
        *files += &format!("{gap}{slot} {name}");
    }
    assert!(folders.len() <= plan.context.len());
    folders
}

pub(super) fn prefix(plan: &Plan, snapshot: &Snapshot, is_vote: bool) -> Result<String> {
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
        "neighbor": snapshot.neighbor.as_deref().map(|s| page(s, 0)).transpose()?,
        "max_files": plan.max_files,
    });
    if !is_vote {
        prefix_val["catalog"] = json!(catalog(plan));
        prefix_val["companions"] = json!(companions(snapshot)?);
    }
    if let Some(diff) = &plan.change_diff
        && let Some(obj) = prefix_val.as_object_mut()
    {
        obj.insert("change_diff".into(), json!(diff));
    }
    if let Some(focus) = &plan.area_focus
        && let Some(obj) = prefix_val.as_object_mut()
    {
        obj.insert("focus".into(), json!(focus));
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
    let prefix = prefix_val.to_string();
    assert!(is_vote || prefix.starts_with("{\"catalog\""));
    Ok(prefix)
}
