mod context;
mod exchange;
mod intent;
mod panel;
mod tools;

use crate::{
    catalog::{MODELS, resolve},
    model::{
        Effort, Finish, ModelProvider, REASONING_ECHO_BYTES_MAX, REPLY_BYTES_MAX, Request, Response,
    },
};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use context::writers;
use exchange::Exchange;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Instant;
use symbiote_core::knobs::KNOBS;
use symbiote_core::{Action, Claim, Edit, Reply, Step, clipped};
use symbiote_engine::{
    Also, BudgetStop, Bug, Meter, PROBE_BYTES_MAX, Plan, Questions, Runtime, Sheet, Snapshot,
    TITLE_BYTES_MAX, now_ms,
};

const TURNS_MAX: usize = 60;
const TRIALS_MAX: usize = 4;
const TESTS_MAX: usize = 8;
const LEADS_MAX: usize = 4;
const LEAD_TURNS_MAX: usize = 16;
const CLAIM_TEXT_CHARS_MAX: usize = 1024;
const SUMMARY_CHARS_MAX: usize = 600;
const DRAFT_PROJECTION_CHARS_MAX: usize = 16 * 1024;
const JSON_OBJECT_TRIES_MAX: usize = 64;
const JSON_TEXT_BYTES_MAX: usize = 2 * REPLY_BYTES_MAX as usize;
const _: () = {
    assert!(CLAIM_TEXT_CHARS_MAX >= SUMMARY_CHARS_MAX);
    assert!(LEAD_TURNS_MAX <= TURNS_MAX);
    assert!(TESTS_MAX < LEAD_TURNS_MAX);
    assert!(DRAFT_PROJECTION_CHARS_MAX * 4 <= REASONING_ECHO_BYTES_MAX);
};

pub type Bench<'a> = dyn Fn(Claim) -> Result<Value> + 'a;

pub fn ask<M: ModelProvider>(
    model: &mut M,
    step: &Step,
    (plan, snapshot): (&Plan, &Snapshot),
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
    trial: impl FnMut(&mut M, (&Edit, bool), &mut Sheet) -> Result<Option<Value>>,
) -> Result<Reply> {
    if step.is_front() {
        return intent::write(model, step, (plan, snapshot), sheet);
    }
    let is_mend = matches!(step, Step::Hunt)
        && sheet
            .correction
            .as_ref()
            .is_some_and(|c| c.get("prior").and_then(|p| p.get("repair_probe")).is_some());

    let (id, message) = context::prepare(step, plan, sheet, is_mend)?;
    let is_vote = matches!(step, Step::Judge(_) | Step::Review(_));
    let prefix = context::prefix(plan, snapshot, step)?;
    let job = [Action::Hunt, Action::Repair][usize::from(matches!(step, Step::Repair(_)))];
    let spares = plan.standings.line(job, MODELS, &[id.to_owned()]);
    assert!(!spares.contains(&id));
    let origin = sheet.origin.clone();
    let task = Exchange {
        id,
        prefix: &prefix,
        max_turns: TURNS_MAX,
        can_read: true,
        effort: match step {
            Step::Judge(_) => KNOBS.judge,
            Step::Review(_) => KNOBS.review,
            Step::Repair(_) => KNOBS.repair,
            _ => KNOBS.hunt,
        },
        spares: &spares,
        plan,
        snapshot,
        origin: origin.as_ref(),
    };
    if is_vote {
        assert!(!is_mend);
        return panel::evaluate(model, step, task, &message, sheet);
    }
    sheet.meter.model = Some(id.to_owned());
    match step {
        Step::Locate => locate(model, task, &message, sheet).map(Reply::Locate),
        Step::Hunt => hunt(model, task, &message, sheet, bench).map(Reply::Hunt),
        Step::Repair(_) => repair(model, task, &message, sheet, bench, trial),
        _ => bail!("invalid response stage"),
    }
}

fn locate(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
) -> Result<Option<String>> {
    assert!(stage["request"].is_string());
    let found = task.checked(model, stage, sheet, None, |_, data, sheet: &mut Sheet| {
        sheet.covered = clean_summary(data["covered"].as_str().map(str::to_owned));
        Ok(match data.get("target") {
            Some(Value::Null) => Ok(None),
            Some(Value::String(path)) => repairable(task.plan, path.clone()).map(Some),
            _ => Err(anyhow::anyhow!("invalid target: expected a path or null")),
        })
    })??;
    sheet.thread = None;
    let is_ours = |path: &String| task.plan.editable.contains_key(path);
    assert!(found.as_ref().is_none_or(is_ours));
    Ok(found)
}

fn repairable(plan: &Plan, target: String) -> Result<String> {
    assert!(plan.editable.contains_key(&plan.target));
    ensure!(
        plan.editable.contains_key(&target),
        "invalid target: {target:.200} cannot be repaired here, take another file"
    );
    Ok(target)
}

const READ_ON: &str = "Before you end without a finding: only the beginning of some files of this \
    invariant was read. Read on where it says, or say in covered, in one sentence, why the rest \
    cannot matter for this invariant:";

fn hunt(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
) -> Result<Option<Claim>> {
    let is_mend = !stage["correction"].is_null();
    let is_search = task.plan.basis.is_some() && !is_mend;
    let (mut is_reminded, mut is_partial) = (false, false);
    let done = task.checked(model, stage, sheet, bench, |_, data, sheet: &mut Sheet| {
        let note = clean_summary(data["covered"].as_str().map(str::to_owned));
        sheet.covered = note.or(sheet.covered.take());
        let is_own = data["finding"]["breaks_invariant"].as_bool();
        sheet.is_other = is_own == Some(false);
        let found = lead(task.plan, data);
        is_partial = false;
        if is_search && matches!(found, Ok(None)) {
            let left = context::unread(task.plan, task.snapshot, &sheet.meter)?;
            sheet.read = Some(task.snapshot.companions.len() + 1 - left.len());
            is_partial = !left.is_empty() && !is_reminded;
            is_reminded |= is_partial;
            if is_partial {
                return Ok(Err(anyhow::anyhow!("{READ_ON} {}.", left.join(", "))));
            }
        }
        Ok(found.and_then(|found| {
            ensure!(
                is_own.is_some() || !is_search || found.is_none(),
                "invalid finding: breaks_invariant has to be true or false"
            );
            Ok(found)
        }))
    })?;
    let found = if is_partial { None } else { done? };
    sheet.thread.take_if(|_| is_mend);
    let (target, claim) = found.unzip();
    sheet.target = target.filter(|path| !is_mend && *path != task.plan.target);
    assert!(sheet.target.is_none() || claim.is_some());
    Ok(claim)
}

pub fn leads(
    model: &mut impl ModelProvider,
    (plan, snapshot): (&Plan, &Snapshot),
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
    asked: &mut Questions,
) -> Result<()> {
    assert!(sheet.leads.is_empty());
    assert!(asked.more.is_some() || asked.other.is_some());
    let hunter = sheet.meter.model.as_deref().and_then(resolve);
    let hunter = hunter.context("unregistered model")?.id;
    if let (None, Some(claim)) = (&sheet.thread, &asked.more) {
        let prefix = context::prefix(plan, snapshot, &Step::Hunt)?;
        let stage = context::hunt(plan, plan.lens, sheet);
        let earlier = exchange::recalled(prefix, &stage, (hunter, claim));
        sheet.thread = Some((hunter.to_owned(), earlier));
    }
    let origin = sheet.origin.clone();
    let spares = plan
        .standings
        .line(Action::Hunt, MODELS, &[hunter.to_owned()]);
    let task = Exchange {
        id: hunter,
        prefix: "",
        max_turns: LEAD_TURNS_MAX,
        can_read: true,
        effort: KNOBS.hunt,
        spares: &spares,
        plan,
        snapshot,
        origin: origin.as_ref(),
    };
    let check = |_: &mut _, data, _: &mut _| Ok(lead(plan, data));
    while asked.more.is_some()
        && sheet.leads.len() < LEADS_MAX
        && let Some(lead) = task.checked(model, &json!({"more":true}), sheet, bench, check)??
    {
        record(plan, sheet, lead);
    }
    assert!(sheet.leads.len() <= LEADS_MAX);
    asked.more = None;
    if let Some(lens) = asked.other {
        assert_ne!(plan.lens, lens);
        let stage = context::hunt(plan, lens, sheet);
        let task = Exchange {
            max_turns: TURNS_MAX,
            ..task
        };
        let claim = hunt(model, task, &stage, sheet, bench)?;
        sheet.also = Some(Also {
            lens,
            found: claim.is_some(),
            covered: sheet.covered.take(),
        });
        if let Some(claim) = claim {
            let target = sheet.target.take();
            let target = target.unwrap_or_else(|| plan.target.clone());
            record(plan, sheet, (target, claim));
        }
        asked.other = None;
    }
    Ok(())
}

fn record(plan: &Plan, sheet: &mut Sheet, (target, claim): (String, Claim)) {
    assert!(plan.editable.contains_key(&target));
    assert!(sheet.meter.model.is_some());
    sheet.leads.push(Bug {
        target: Some(target),
        runtime: Some(plan.recipe.runtime),
        claim: Some(claim),
        finder: sheet.meter.model.clone(),
        ..Bug::default()
    });
}

fn lead(plan: &Plan, mut data: Value) -> Result<Option<(String, Claim)>> {
    let found = data.get_mut("finding").and_then(Value::as_object_mut);
    let target = found.and_then(|found| {
        found.remove("breaks_invariant");
        found.remove("target")
    });
    let target = match target {
        Some(Value::String(path)) => path,
        _ => plan.target.clone(),
    };
    let target = repairable(plan, target)?;
    let claim = finding(plan.recipe.runtime, data)?;
    assert!(plan.editable.contains_key(&target));
    Ok(claim.map(|claim| (target, claim)))
}

fn repair<M: ModelProvider>(
    model: &mut M,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
    mut trial: impl FnMut(&mut M, (&Edit, bool), &mut Sheet) -> Result<Option<Value>>,
) -> Result<Reply> {
    let refused = &stage["correction"]["prior"]["replace_patch"];
    let refused: Option<Edit> = serde_json::from_value(refused.clone()).ok();
    let mut tried: Option<(Edit, Value)> = None;
    let mut trials = 0;
    let outcome = task.checked(model, stage, sheet, bench, |model, data, sheet| {
        let last = tried.as_ref().map(|(edit, _)| edit).or(refused.as_ref());
        let edit = match proposal(data, task.plan, task.snapshot, last) {
            Ok(edit) => edit,
            Err(why) => return Ok(Err(json!({"patch_error": why}))),
        };
        let evidence = match &tried {
            Some((last, evidence)) if *last == edit => evidence.clone(),
            earlier => {
                let is_first = earlier.is_none() && stage["correction"].is_null();
                match trial(model, (&edit, is_first), sheet)? {
                    Some(evidence) => evidence,
                    None => return Ok(Ok(Some(edit))),
                }
            }
        };
        trials += 1;
        assert!(trials <= TRIALS_MAX);
        tried = Some((edit, evidence.clone()));
        Ok(if trials < TRIALS_MAX {
            Err(evidence)
        } else {
            Ok(None)
        })
    })?;
    let mut problem = match (outcome, &tried) {
        (Ok(Some(edit)), _) => return Ok(Reply::Repair(Some(edit))),
        (Err(problem), _) => problem,
        (Ok(None), last) => {
            sheet.thread = None;
            last.as_ref().expect("a refused trial").1.clone()
        }
    };
    assert!(problem.is_object());
    let unusable = problem.get("patch_error").is_some();
    sheet.meter.reason = Some(
        if unusable {
            "invalid_edit"
        } else {
            "failed_trial"
        }
        .into(),
    );
    if let Some((edit, _)) = tried {
        problem["prior"] = json!({"replace_patch": edit});
    }
    sheet.correction = Some(problem);
    Ok(Reply::Repair(None))
}

fn proposal(
    data: Value,
    plan: &Plan,
    snapshot: &Snapshot,
    last: Option<&Edit>,
) -> Result<Edit, String> {
    let mut edit: Edit =
        serde_json::from_value(data).map_err(|why| format!("invalid edit JSON: {why}"))?;
    edit.invariant = clean_summary(edit.invariant.take()).map(|s| s.chars().take(400).collect());
    let mut fits = snapshot.try_patched(plan, &edit);
    if fits.is_err()
        && let Some(last) = last
    {
        let edits = [last.edits.as_slice(), &edit.edits].concat();
        let whole = Edit {
            edits,
            ..edit.clone()
        };
        if let Ok(patches) = snapshot.try_patched(plan, &whole) {
            (edit, fits) = (whole, Ok(patches));
        }
    }
    let patches = fits?;
    assert!(!patches.is_empty());
    assert!(patches.len() <= plan.max_files);
    Ok(edit)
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

fn finding(runtime: Runtime, data: Value) -> Result<Option<Claim>> {
    let raw = if let Some(obj) = data.as_object() {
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
    let mut claim: Claim =
        serde_json::from_value(raw).map_err(|why| anyhow::anyhow!("invalid claim: {why}"))?;
    claim.existing = None;
    let title = clean_summary(Some(claim.title)).context("invalid title: expected one line")?;
    claim.title = clipped(&title, TITLE_BYTES_MAX).to_owned();
    assert!(claim.title.len() <= TITLE_BYTES_MAX);
    claim.claim = clean_text(claim.claim.take(), CLAIM_TEXT_CHARS_MAX);
    claim.evidence = clean_text(claim.evidence.take(), CLAIM_TEXT_CHARS_MAX);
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
    if let Err(error) = &reply {
        let is_unpriced = error.downcast_ref() == Some(&BudgetStop::UNPRICED);
        let why = ["provider_failure", "no_known_price"][usize::from(is_unpriced)];
        meter.reason = Some(why.into());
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
    plan: &Plan,
    snapshot: &Snapshot,
    sheet: &mut Sheet,
) -> Result<(bool, Option<String>)> {
    let judges = plan.standings.line(Action::Judge, MODELS, &[]);
    let (&id, spares) = judges.split_first().context("no judge")?;
    assert!(!spares.contains(&id));
    let prefix = json!({
        "runtime": plan.recipe.runtime,
        "catalog": context::catalog(plan),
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
        prefix: &prefix,
        max_turns: TURNS_MAX,
        can_read: true,
        effort: Effort::High,
        spares,
        plan,
        snapshot,
        origin: None,
    }
    .run(model, &stage, sheet)?;
    match serde_json::from_value::<ReachVerdict>(data) {
        Ok(verdict) => Ok((verdict.reachable, clean_summary(verdict.reason))),
        Err(_) => Ok((true, Some("reachability verdict inconclusive".into()))),
    }
}
