mod commands;
mod context;
pub(crate) use context::shown;
mod exchange;
mod intent;
mod panel;
mod places;

use crate::model::Message;
use crate::verification::proofs;
use crate::{
    catalog::MODELS,
    desk::{Desk, UNCHANGED},
    machine::Machine,
    model::{
        Effort, Finish, ModelProvider, REASONING_ECHO_BYTES_MAX, REPLY_BYTES_MAX, Request, Response,
    },
};
use anyhow::{Context, Result, bail, ensure};
use exchange::{Exchange, Limits, is_spent};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;
use symbiote_core::knobs::KNOBS;
use symbiote_core::pile::Part;
use symbiote_core::{Action, Claim, Edit, Proof, Reply, Severity, Step, clipped};
use symbiote_engine::{
    Check, Meter, PROBE_BYTES_MAX, Plan, Runtime, Sheet, Snapshot, TITLE_BYTES_MAX, now_ms,
};

const TURNS_MAX: usize = 120;
const CLAIM_TEXT_CHARS_MAX: usize = 1024;
const SUMMARY_CHARS_MAX: usize = 600;
const DRAFT_PROJECTION_CHARS_MAX: usize = 16 * 1024;
const PIECE_BYTES_MAX: usize = 400;
const JSON_OBJECT_TRIES_MAX: usize = 64;
const JSON_TEXT_BYTES_MAX: usize = 2 * REPLY_BYTES_MAX as usize;
const _: () = {
    assert!(CLAIM_TEXT_CHARS_MAX >= SUMMARY_CHARS_MAX);
    assert!(DRAFT_PROJECTION_CHARS_MAX * 4 <= REASONING_ECHO_BYTES_MAX);
};

pub fn ask(
    model: &mut impl ModelProvider,
    step: &Step,
    (plan, snapshot, machine): (&Plan, &Snapshot, &dyn Machine),
    sheet: &mut Sheet,
) -> Result<Reply> {
    if step.is_front() {
        return intent::write(model, step, (plan, snapshot, machine), sheet);
    }
    let prior = sheet.correction.as_ref().map(|told| &told["prior"]);
    let is_mend =
        matches!(step, Step::Hunt) && prior.is_some_and(|p| p.get("repair_probe").is_some());
    let draft = prior.and_then(|prior| Edit::deserialize(&prior["replace_patch"]).ok());
    let ((id, effort), mut message) = context::prepare(step, plan, sheet, is_mend)?;
    if is_mend {
        let told = &message["correction"];
        let evidence = &told["prior"]["repair_probe"]["evidence"];
        let cited = [evidence, &told["probe_output"], &told["check_diagnostic"]];
        let judges = told["review_summary"].as_array().into_iter().flatten();
        let cited = cited.into_iter().chain(judges).filter_map(Value::as_str);
        let cited: Vec<_> = cited.collect();
        let pages = [(&*plan.target, snapshot.source.clone())].into();
        message["places"] = json!(places::places((plan, snapshot), &cited, (&pages, 1)));
    }
    if let Step::Repair(proof) = step
        && !proof.rest.is_empty()
    {
        list(&mut message, proof, plan)?;
    }
    let prefix = context::prefix(plan, snapshot, step, sheet.fast, &sheet.reading)?;
    if let Step::Review(fix) = step {
        message["causes"] = json!(causes(&fix.proof, (plan, snapshot), &prefix));
    }
    let origin = sheet.origin.clone();
    let files = standing(step, plan, snapshot)?;
    let (writers, without) = (sheet.writers.clone(), sheet.exclude_models.clone());
    let spot = context::spot(step, plan, sheet);
    let job = (plan, step.action().context("no job")?, sheet.word, effort);
    let stand_in =
        |tried: &[String], meter: &Meter| next(job, (&writers, &without, spot), (tried, meter));
    let who = speaker(step)?;
    let task = Exchange {
        id,
        who: &who,
        limits: Limits::select(&who, plan),
        prefix: &prefix,
        effort,
        stand_in: &stand_in,
        without: &without,
        plan,
        snapshot,
        origin: origin.as_ref(),
        machine,
        files: &files,
        draft: draft.as_ref(),
    };
    if matches!(step, Step::Judge(_) | Step::Review(_)) {
        assert!(!is_mend);
        return panel::evaluate(model, step, task, &message, sheet);
    }
    sheet.meter.model = Some(id.to_owned());
    match step {
        Step::Hunt => hunt(model, task, &mut message, sheet).map(Reply::Hunt),
        Step::Repair(_) => repair(model, task, &message, sheet, step.rest().len() + 1),
        _ => bail!("invalid response stage"),
    }
}

fn causes(proof: &Proof, (plan, snapshot): (&Plan, &Snapshot), shown: &str) -> Vec<Value> {
    let told = proofs(proof).flat_map(|own| &own.judge_reasons);
    let told: Vec<_> = told.map(String::as_str).collect();
    let pages = [(&*plan.target, snapshot.source.clone())].into();
    let mut causes = places::places((plan, snapshot), &told, (&pages, 1));
    causes.retain(|place| !shown.contains(&place["source"].to_string()));
    assert!(!shown.is_empty());
    assert!(!told.is_empty() || causes.is_empty());
    causes
}

fn next(
    (plan, job, word, effort): (&Plan, Action, Option<Effort>, Effort),
    (writers, without, spot): (&[String], &[String], symbiote_core::economy::Spot),
    (tried, meter): (&[String], &Meter),
) -> Option<symbiote_core::economy::Arm<'static>> {
    if job == Action::Hunt && context::map(plan).is_some() {
        return None;
    }
    let without = [tried, without].concat();
    let own = meter.calls.iter().filter_map(Meter::writer);
    let mut turns: Vec<_> = writers.iter().chain(own).cloned().collect();
    turns.dedup();
    assert!(turns.len() <= writers.len() + meter.calls.len());
    let next = if job == Action::Repair {
        let next = plan.economy.next(MODELS, &turns, &without, spot);
        next.map(|next| (next, plan.economy.level(next, spot.round, word)))
    } else {
        let line = plan.standings.line(job, MODELS, &without);
        line.first().map(|&id| (id, effort))
    };
    assert!(next.is_none_or(|(next, _)| MODELS.contains(&next)));
    assert!(next.is_none_or(|(next, _)| !without.iter().any(|model| model == next)));
    next
}

fn speaker(step: &Step) -> Result<String> {
    let action = json!(step.action().context("no job")?);
    let who = action.as_str().context("no name")?.to_owned();
    assert!(!who.is_empty());
    assert!(!who.contains(' '));
    Ok(who)
}

fn standing(step: &Step, plan: &Plan, snapshot: &Snapshot) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    if plan.update.is_some() {
        return Ok(files);
    }
    if let Step::Review(fix) = step {
        let fixed = snapshot.try_patched(plan, &fix.edit);
        let fixed = fixed.map_err(anyhow::Error::msg)?.into_iter();
        files.extend(fixed.map(|file| (file.path, file.contents)));
        assert!(!files.is_empty());
    }
    if let Some(claim) = step.claim() {
        let others = step.rest().iter().map(|one| &one.proof.claim);
        for (nr, claim) in std::iter::once(claim).chain(others).enumerate() {
            let path = match &claim.existing {
                Some(path) => path.clone(),
                None if nr == 0 => snapshot.probe_path.clone(),
                None => format!("{}.{nr}", snapshot.probe_path),
            };
            let before = files.insert(path, claim.probe.clone());
            if let Some(before) = before {
                ensure!(
                    claim.existing.is_some() && before == claim.probe,
                    "conflicting tests"
                );
            }
        }
    }
    Ok(files)
}

fn hunt(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    stage: &mut Value,
    sheet: &mut Sheet,
) -> Result<Option<Claim>> {
    let is_mend = !stage["correction"].is_null();
    if let Some(own) = task.origin
        && is_spent(own, task.who, task.limits)?
    {
        sheet.over.push(task.who.to_owned());
        return Ok(None);
    }
    let basis = task.plan.basis.as_ref();
    let reported = basis.is_some_and(|basis| basis.request["report"].is_string());
    let prior = stage
        .pointer_mut("/correction/prior/repair_probe")
        .and_then(Value::as_object_mut)
        .and_then(|claim| claim.remove("severity"));
    let mapped = context::map(task.plan).is_some();
    let done = task.checked(
        model,
        stage,
        sheet,
        |mut data, sheet, desk, (_, messages)| {
            if mapped && let Err(why) = witnessed(task.plan, &mut data, messages) {
                return Ok(Err(why));
            }
            if reported && data["finding"]["breaks_invariant"] == false {
                data["finding"] = Value::Null;
            }
            if let Err(why) = take_probe(&mut data, is_mend, desk)? {
                return Ok(Err(anyhow::anyhow!("invalid probe: {why}")));
            }
            let note = clean_summary(data["covered"].as_str().map(str::to_owned));
            sheet.covered = note.or(sheet.covered.take());
            let is_own = data["finding"]["breaks_invariant"].as_bool();
            sheet.is_other = is_own == Some(false);
            let found = lead(task.plan, data).and_then(|found| {
                ensure!(
                    is_own.is_some() || is_mend || mapped || basis.is_none() || found.is_none(),
                    "invalid finding: breaks_invariant has to be true or false"
                );
                Ok(found)
            });
            Ok(found)
        },
    )?;
    let found = done?;
    let automated = basis.is_some_and(|basis| basis.request["automated"].is_object());
    if is_mend || reported || automated {
        sheet.over.push(task.who.to_owned());
    }
    let (target, mut claim) = found.unzip();
    if let Some(claim) = &mut claim {
        let call = sheet.meter.calls.last_mut().expect("a finding has a model");
        call.severity = claim.severity;
        claim.severity = claim.severity.or_else(|| prior.as_ref().and_then(grade));
    }
    sheet.target = target.filter(|path| *path != task.plan.target);
    assert!(sheet.target.is_none() || claim.is_some());
    Ok(claim)
}

fn witnessed(plan: &Plan, data: &mut Value, messages: &[Message]) -> Result<()> {
    assert!(!messages.is_empty());
    assert!(plan.basis.is_some());
    if !data.get("finding").is_some_and(Value::is_null) {
        let path = data["finding"]["target"].as_str();
        let command = context::shown(&plan.beside(path)?.probe_command);
        if !failed(messages, &command) || data["finding"]["kind"] != "bug" || path.is_none() {
            anyhow::bail!(
                "Report a functional bug with target after {command} fails, or return null"
            );
        }
        if let Some(fields) = data["finding"].as_object_mut() {
            fields.remove("probe");
        }
    }
    Ok(())
}

fn failed(messages: &[Message], command: &str) -> bool {
    assert!(!messages.is_empty());
    assert!(!command.is_empty());
    let Some(end) = messages
        .iter()
        .rposition(|message| !exchange::is_wrap_notice(message))
    else {
        return false;
    };
    let shown = &messages[..=end];
    let Some(Message::Tool { id, content }) = shown.last() else {
        return false;
    };
    let calls = shown.iter().rev().find_map(|message| match message {
        Message::Calls { calls, .. } => Some(calls),
        _ => None,
    });
    let tool = calls
        .and_then(|calls| calls.last())
        .filter(|call| call.id == *id);
    let ran = tool.and_then(|call| crate::desk::asked(&call.arguments));
    content.starts_with("exit ")
        && !content.starts_with("exit 0")
        && ran.is_some_and(|(ran, _)| ran.trim() == command)
}

fn take_probe(data: &mut Value, is_mend: bool, desk: &mut Desk<'_>) -> Result<Result<(), String>> {
    for typed in ["/probe", "/finding/probe"] {
        if let Some(Value::String(probe)) = data.pointer_mut(typed) {
            *probe = unrolled(probe);
        }
    }
    let found = data.get_mut("finding").and_then(Value::as_object_mut);
    let Some(found) = found else {
        return Ok(Ok(()));
    };
    if is_mend {
        found.remove("target");
    }
    if found.contains_key("probe") {
        return Ok(Ok(()));
    }
    let target = found.get("target").and_then(Value::as_str);
    let recipe = desk.place.0.beside(target)?;
    let probe = match desk.file(&recipe.probe_path)? {
        Ok(probe) => probe,
        Err(why) => {
            let command = context::shown(&recipe.probe_command);
            return Ok(Err(format!("{why}. Put the probe there and run {command}")));
        }
    };
    found.insert("probe".into(), json!(probe));
    Ok(Ok(()))
}

fn lead(plan: &Plan, mut data: Value) -> Result<Option<(String, Claim)>> {
    assert!(plan.editable.contains_key(&plan.target));
    let found = data.get_mut("finding").and_then(Value::as_object_mut);
    let target = found.and_then(|found| {
        found.remove("breaks_invariant");
        found.remove("target")
    });
    let target = match target {
        Some(Value::String(path)) => path,
        _ => plan.target.clone(),
    };
    ensure!(
        plan.editable.contains_key(&target),
        "invalid target: {target:.200} cannot be repaired here, take another file"
    );
    let claim = finding(plan.recipe.runtime, data)?;
    Ok(claim.map(|claim| (target, claim)))
}

fn repair(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
    bugs: usize,
) -> Result<Reply> {
    assert!(stage["evidence"].is_object());
    assert!(sheet.refused.is_empty());
    let draft = task.checked(model, stage, sheet, |mut data, sheet, desk, _| {
        record_open(&mut data, &mut sheet.meter, bugs);
        let unfixed = clean_summary(data["unfixed"].as_str().map(str::to_owned));
        Ok(match (proposal(&data, desk, bugs)?, unfixed) {
            (Err(why), Some(unfixed)) if why == UNCHANGED => Ok(Err(unfixed)),
            (edit, _) => edit.map(Ok).map_err(|why| json!({"patch_error": why})),
        })
    })?;
    let (reason, problem) = match draft {
        Ok(Ok((edit, left))) => {
            let writer = sheet.meter.model.clone().context("no writer")?;
            let left = left.into_iter();
            sheet.refused = left.map(|(nr, why)| (nr, writer.clone(), why)).collect();
            let edit = apart(after(edit, task, sheet)?, (task.plan, task.snapshot));
            return Ok(Reply::Repair(Some(edit)));
        }
        Ok(Err(why)) => ("blocked", json!({"patch_error": why})),
        Err(problem) => ("invalid_edit", problem),
    };
    assert!(problem["patch_error"].is_string());
    sheet.meter.reason = Some(reason.into());
    sheet.correction = Some(problem);
    Ok(Reply::Repair(None))
}

fn record_open(data: &mut Value, meter: &mut Meter, bugs: usize) {
    use symbiote_core::WAYS_MAX;
    assert!(bugs > 0);
    assert!(meter.way_reports.len() <= bugs);
    for (nr, report) in meter.way_reports.iter_mut().enumerate() {
        report.open.clear();
        let answer = if bugs == 1 {
            Some(&mut *data)
        } else {
            data.get_mut("bugs")
                .and_then(Value::as_array_mut)
                .and_then(|list| list.iter_mut().take(bugs).find(|own| own["bug"] == nr))
        };
        let fields = answer.and_then(Value::as_object_mut);
        let Some(Value::Array(open)) = fields.and_then(|fields| fields.remove("open")) else {
            continue;
        };
        if !report.shown {
            continue;
        }
        for index in open.iter().take(WAYS_MAX).filter_map(Value::as_u64) {
            if index < WAYS_MAX as u64 && !report.open.contains(&(index as usize)) {
                report.open.push(index as usize);
            }
        }
    }
}

fn after(edit: Edit, task: Exchange<'_>, sheet: &mut Sheet) -> Result<Edit> {
    let (plan, snapshot) = (task.plan, task.snapshot);
    let Some(command) = plan.after.get(&Action::Repair) else {
        return Ok(edit);
    };
    let started = Instant::now();
    let mut files = snapshot
        .try_patched(plan, &edit)
        .map_err(anyhow::Error::msg)?;
    files.retain(|file| edit.edits.iter().any(|own| own.path == file.path));
    let files = files
        .into_iter()
        .map(|file| (file.path, file.contents))
        .collect();
    let mut desk = Exchange {
        origin: None,
        files: &files,
        draft: None,
        ..task
    }
    .desk();
    let ran = desk.after(&shown(command));
    desk.close()?;
    let (code, edits) = ran?;
    let edits = edits.map(|edits| Edit {
        edits,
        ..edit.clone()
    });
    let (plan, snapshot) = desk.place;
    let paths = |edit: &Edit| Vec::from_iter(edit.edits.iter().map(|own| own.path.clone()));
    let is_same = |new: &Edit| edit.parts.is_empty() || paths(new) == paths(&edit);
    let changed = edits.filter(is_same);
    let changed = changed.and_then(|edit| snapshot.fitting(plan, edit).ok());
    assert!(code == 0 || changed.is_none());
    let is_refused = code == 0 && changed.is_none();
    sheet.meter.checks.push(Check {
        phase: ["after", "after_refused"][usize::from(is_refused)].into(),
        index: 0,
        code,
        duration_ms: started.elapsed().as_millis() as u64,
        test: None,
    });
    Ok(changed.unwrap_or(edit))
}

fn list(stage: &mut Value, proof: &Proof, plan: &Plan) -> Result<()> {
    assert!(!proof.rest.is_empty());
    let targets = proof.rest.iter().map(|one| &one.target);
    let targets = std::iter::once(&plan.target).chain(targets);
    let bugs = targets.zip(proofs(proof)).enumerate();
    let bugs = bugs.map(|(nr, (path, own))| {
        let mut bug = json!({
            "bug": nr,
            "path": path,
            "claim": own.claim,
            "failure": own.failure,
            "judge_reasons": own.judge_reasons,
        });
        if !own.ways.is_empty() {
            bug["ways"] = json!(own.ways);
        }
        bug
    });
    let bugs = Vec::from_iter(bugs);
    assert_eq!(bugs.len(), proof.rest.len() + 1);
    stage["evidence"] = json!({"bugs": bugs});
    let stage = stage.as_object_mut().context("no stage")?;
    stage.remove("judge_reasons");
    Ok(())
}

#[derive(Deserialize)]
struct Mended {
    bug: usize,
    #[serde(default)]
    pieces: Vec<usize>,
    test: Option<String>,
    invariant: Option<String>,
    unfixed: Option<String>,
}

type Left = Vec<(usize, String)>;

fn split(edit: &mut Edit, data: &Value, bugs: usize) -> Result<Left, String> {
    assert!(bugs > 1);
    assert!(edit.parts.is_empty());
    let pieces = edit.edits.iter().enumerate().map(|(nr, own)| {
        let cut = [&own.before, &own.after].map(|text| clipped(text, PIECE_BYTES_MAX));
        json!({"piece": nr, "path": own.path, "before": cut[0], "after": cut[1]})
    });
    let pieces = json!(Vec::from_iter(pieces));
    let refuse = |why: &str| format!("{why}. The pieces of your patch, each cut short: {pieces}");
    let mended = Vec::<Mended>::deserialize(&data["bugs"]);
    let mut mended = mended.map_err(|why| refuse(&format!("invalid \"bugs\": {why}")))?;
    mended.sort_by_key(|own| own.bug);
    if !mended.iter().map(|own| own.bug).eq(0..bugs) {
        let last = bugs - 1;
        return Err(refuse(&format!(
            "\"bugs\" needs each bug from 0 to {last} once"
        )));
    }
    let mut left = vec![];
    for Mended {
        bug,
        pieces,
        test,
        invariant,
        unfixed,
    } in mended
    {
        let invariant = clean_summary(invariant);
        match clean_summary(unfixed) {
            Some(why) => left.push((bug, why)),
            None => edit.parts.push(Part {
                pieces,
                test,
                invariant,
            }),
        }
    }
    if edit.parts.is_empty() {
        return Err(refuse("mend at least one bug of the list"));
    }
    if !edit.is_split(edit.parts.len()) {
        return Err(refuse(
            "each mended bug needs its pieces, and each piece a bug that it serves",
        ));
    }
    assert_eq!(edit.parts.len() + left.len(), bugs);
    edit.lead();
    assert!(left.len() < bugs);
    Ok(left)
}

fn apart(edit: Edit, (plan, snapshot): (&Plan, &Snapshot)) -> Edit {
    if edit.parts.is_empty() {
        return edit;
    }
    let mut new = edit.clone().by_test();
    let paths: Vec<_> = new.edits.iter().map(|own| own.path.clone()).collect();
    for (at, path) in paths.iter().enumerate() {
        if new.parts.iter().any(|part| part.pieces.contains(&at)) {
            continue;
        }
        let is_beside = |part: &&mut Part| part.pieces.iter().any(|own| paths[*own] == *path);
        let beside = new.parts.iter_mut().filter(is_beside);
        beside.for_each(|part| part.pieces.push(at));
    }
    let text = |edit: &Edit| {
        let files = snapshot.patched(plan, edit)?.into_iter();
        Some(
            files
                .map(|file| (file.path, file.contents))
                .collect::<Vec<_>>(),
        )
    };
    assert!(edit.is_split(edit.parts.len()));
    assert_eq!(new.parts.len(), edit.parts.len());
    assert_eq!(new.edits.len(), paths.len());
    let is_same = new.is_split(new.parts.len()) && text(&new) == text(&edit);
    if is_same { new } else { edit }
}

fn proposal(
    data: &Value,
    desk: &mut Desk<'_>,
    bugs: usize,
) -> Result<Result<(Edit, Left), String>> {
    let edits = match desk.edits()? {
        Ok(edits) => edits,
        Err(why) => return Ok(Err(why)),
    };
    assert!(!edits.is_empty());
    let text = |key: &str| data[key].as_str().map(str::to_owned);
    let mut edit = Edit {
        edits,
        test: text("test"),
        invariant: clean_summary(text("invariant")),
        parts: vec![],
    };
    let (plan, snapshot) = desk.place;
    let left = match bugs {
        1 => Ok(vec![]),
        _ => split(&mut edit, data, bugs),
    };
    Ok(left.and_then(|left| Ok((snapshot.fitting(plan, edit)?, left))))
}

fn clean_text(text: Option<String>, max: usize) -> Option<String> {
    let text = text?;
    let clean: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(max)
        .collect();
    assert!(clean.chars().count() <= max);
    (!clean.is_empty()).then_some(clean)
}

fn clean_summary(text: Option<String>) -> Option<String> {
    let clean = clean_text(text, SUMMARY_CHARS_MAX)?.replace('\n', " ");
    assert!(!clean.chars().any(char::is_control));
    Some(clean)
}

fn grade(value: &Value) -> Option<Severity> {
    value.as_str()?;
    Severity::deserialize(value).ok()
}

fn finding(runtime: Runtime, data: Value) -> Result<Option<Claim>> {
    let mut raw = if let Some(obj) = data.as_object() {
        if let Some(inner) = obj.get("finding") {
            if inner.is_null() {
                return Ok(None);
            }
            inner.clone()
        } else if obj.contains_key("title") && obj.contains_key("probe") {
            data
        } else {
            bail!("invalid finding: expected finding or title and probe");
        }
    } else {
        bail!("invalid finding: expected an object");
    };
    if let Some(fix) = raw.get_mut("fix").filter(|fix| !fix.is_string()) {
        let steps = fix.as_array().into_iter().flatten();
        let steps: Vec<_> = steps.filter_map(Value::as_str).collect();
        *fix = steps.join("\n").into();
    }
    let severity = raw
        .as_object_mut()
        .and_then(|fields| fields.remove("severity"));
    let mut claim: Claim =
        serde_json::from_value(raw).map_err(|why| anyhow::anyhow!("invalid claim: {why}"))?;
    claim.severity = severity.as_ref().and_then(grade);
    claim.existing = None;
    let title = clean_summary(Some(claim.title)).context("invalid title: expected one line")?;
    claim.title = clipped(&title, TITLE_BYTES_MAX).to_owned();
    assert!(claim.title.len() <= TITLE_BYTES_MAX);
    claim.claim = clean_text(claim.claim.take(), CLAIM_TEXT_CHARS_MAX);
    claim.evidence = clean_text(claim.evidence.take(), CLAIM_TEXT_CHARS_MAX);
    claim.fix = clean_text(claim.fix.take(), CLAIM_TEXT_CHARS_MAX);
    ensure!(
        claim.probe.len() <= PROBE_BYTES_MAX
            && !claim.probe.trim().is_empty()
            && runtime.matches_probe(&claim.probe)
            && !claim.probe.contains('\0'),
        "invalid probe: expected one runnable probe of 1 to {PROBE_BYTES_MAX} bytes"
    );
    Ok(Some(claim))
}

fn is_unescaped_quote(bytes: &[u8], idx: usize) -> bool {
    assert!(idx < bytes.len());
    assert_eq!(bytes[idx], b'"');
    let mut slashes = 0usize;
    let mut cur = idx;
    while cur > 0 && bytes[cur - 1] == b'\\' {
        slashes += 1;
        cur -= 1;
    }
    assert_eq!(slashes + cur, idx);
    slashes.is_multiple_of(2)
}

fn unrolled(source: &str) -> String {
    let line = source.trim();
    let first = line.split_once("\\n").map_or("", |(first, _)| first);
    let is_closed = |quote: &char| first.matches(*quote).count().is_multiple_of(2);
    if first.is_empty() || line.contains('\n') || !['\'', '"', '`'].iter().all(is_closed) {
        return source.to_owned();
    }
    let mut text = String::from('"');
    for (at, each) in line.char_indices() {
        if each == '"' && is_unescaped_quote(line.as_bytes(), at) {
            text.push('\\');
        }
        text.push(each);
    }
    text.push('"');
    assert!(text.len() >= line.len() + 2);
    serde_json::from_str(&text).unwrap_or_else(|_| source.to_owned())
}

fn scan_last_object(text: &str) -> Option<Value> {
    let bytes = text.as_bytes();
    let mut tried = 0usize;
    let mut end = bytes.len();
    assert!(bytes.len() <= JSON_TEXT_BYTES_MAX + 2);
    while end > 0 && tried < JSON_OBJECT_TRIES_MAX {
        let Some(pos) = bytes[..end].iter().rposition(|&b| b == b'}') else {
            break;
        };
        assert!(pos < end);
        assert!(text.is_char_boundary(pos + 1));
        tried += 1;
        let mut depth = 0usize;
        let mut in_str = false;
        let mut at = pos + 1;
        while at > 0 {
            at -= 1;
            let b = bytes[at];
            if b == b'"' && is_unescaped_quote(bytes, at) {
                in_str = !in_str;
                continue;
            }
            if in_str {
                continue;
            }
            if b == b'}' {
                depth += 1;
            } else if b == b'{' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    assert!(at < pos);
                    assert!(text.is_char_boundary(at));
                    if let Ok(parsed) = serde_json::from_str::<Value>(&text[at..=pos])
                        && parsed.is_object()
                    {
                        return Some(parsed);
                    }
                    break;
                }
            }
        }
        end = pos;
    }
    None
}

pub fn extract_json(raw: &str) -> Option<Value> {
    if raw.len() > JSON_TEXT_BYTES_MAX {
        return None;
    }
    let text = raw.trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(text)
        && parsed.is_object()
    {
        return Some(parsed);
    }
    let mut fenced = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let body = after
            .strip_prefix("json")
            .or_else(|| after.strip_prefix("JSON"))
            .unwrap_or(after);
        let Some(end) = body.find("```") else {
            break;
        };
        fenced.push(body[..end].trim());
        let next = &body[end + 3..];
        assert!(next.len() < rest.len());
        assert!(fenced.len() <= text.len() / 6);
        rest = next;
    }
    for block in fenced.into_iter().rev() {
        if let Ok(parsed) = serde_json::from_str::<Value>(block)
            && parsed.is_object()
        {
            return Some(parsed);
        }
        if let Some(parsed) = scan_last_object(block) {
            return Some(parsed);
        }
    }
    if let Some(parsed) = scan_last_object(text) {
        return Some(parsed);
    }
    let bare = text
        .trim_start_matches('`')
        .strip_prefix("json")
        .or_else(|| text.trim_start_matches('`').strip_prefix("JSON"))
        .unwrap_or_else(|| text.trim_start_matches('`'))
        .trim();
    if !bare.starts_with('{') && bare.ends_with('}') {
        if bare.starts_with('"')
            && bare.contains(':')
            && let Some(parsed) = scan_last_object(&format!("{{{bare}"))
        {
            return Some(parsed);
        }
        if bare.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && bare.contains("\":")
            && let Some(parsed) = scan_last_object(&format!("{{\"{bare}"))
        {
            return Some(parsed);
        }
    }
    None
}

fn content(text: &str, finish: &Finish) -> Result<Value> {
    ensure!(finish == &Finish::Stop, "incomplete inference");
    extract_json(text).context("expected JSON from model")
}

fn complete(
    model: &mut impl ModelProvider,
    request: Request<'_>,
    meter: &mut Meter,
    asked: Instant,
) -> Result<Response> {
    assert_eq!(meter.model.as_deref(), Some(request.profile.id));
    assert!(request.profile.allows(request.effort));
    assert!((1..=request.profile.tokens_max).contains(&request.max_tokens));
    meter.effort = Some(request.effort);
    meter.started_ms = meter.started_ms.or(Some(now_ms()?));
    meter.reason = None;
    let waited_ms = asked.elapsed().as_millis() as u64;
    let answer = model.complete(request);
    meter.duration_ms = u64::try_from(asked.elapsed().as_millis()).ok();
    let usage = match &answer {
        Ok(value) => Some(value.usage),
        Err(_) => model.take_failure_usage(),
    };
    if let Some(mut usage) = usage {
        usage.wait_ms = usage.wait_ms.map(|ms| ms + waited_ms);
        usage
            .apply(meter)
            .inspect_err(|_| meter.reason = Some("provider_failure".into()))?;
        assert!(usage.wait_ms <= meter.duration_ms);
        assert!(usage.first_ms <= meter.duration_ms);
    }
    let reply = answer.and_then(|value| {
        value.validate()?;
        meter.finish_reason = value.finish.label().map(str::to_owned);
        Ok(value)
    });
    if reply.is_err() {
        meter.reason = Some("provider_failure".into());
    }
    reply
}

#[derive(Deserialize)]
struct ReachVerdict {
    reachable: bool,
    reason: Option<String>,
}

pub fn check_reachability(
    model: &mut impl ModelProvider,
    advisory: &symbiote_core::advisory::AdvisoryRecord,
    (plan, snapshot, machine): (&Plan, &Snapshot, &dyn Machine),
    sheet: &mut Sheet,
) -> Result<(bool, Option<String>)> {
    let job = (plan, Action::Judge, None, KNOBS.judge);
    let stand_in =
        |tried: &[String], meter: &Meter| next(job, (&[], &[], 0.into()), (tried, meter));
    let (id, effort) = stand_in(&[], &sheet.meter).context("no judge")?;
    let prefix = json!({
        "runtime": plan.recipe.runtime,
    })
    .to_string();
    let advisory_text = format!(
        "<advisory>\nID: {}\nAliases: {}\nPackage: {} {} ({})\nSeverity: {:?}\nFixed: \
            {}\nSummary: {}\n</advisory>",
        advisory.id,
        advisory.aliases.join(", "),
        advisory.package,
        advisory.version,
        advisory.ecosystem,
        advisory.severity,
        advisory.fixed,
        advisory.summary
    );
    let stage = json!({
        "instructions": include_str!("../prompts/reach.txt"),
        "advisory": advisory_text,
    });
    sheet.meter.model = Some(id.into());

    let data = Exchange {
        id,
        who: "reach",
        limits: Limits::ORDINARY,
        prefix: &prefix,
        effort,
        stand_in: &stand_in,
        without: &[],
        plan,
        snapshot,
        origin: None,
        machine,
        files: &BTreeMap::new(),
        draft: None,
    }
    .run(model, &stage, sheet)?;
    match serde_json::from_value::<ReachVerdict>(data) {
        Ok(verdict) => Ok((verdict.reachable, clean_summary(verdict.reason))),
        Err(_) => Ok((true, Some("reachability verdict inconclusive".into()))),
    }
}
