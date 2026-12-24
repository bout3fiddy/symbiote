mod context;
mod exchange;
mod panel;
mod tools;

use crate::{
    catalog::{ERGO, FIXER, HUNTER, HUNTERS_GUARDS, resolve},
    model::{
        Effort, Finish, Message, ModelProvider, REASONING_ECHO_BYTES_MAX, REPLY_BYTES_MAX, Request,
        Response, Tools,
    },
};
use anyhow::{Context, Result, bail, ensure};
use exchange::Exchange;
use serde::Deserialize;
use serde_json::{Value, json};
use symbiote_core::{Claim, Edit, Reply, Step};
use symbiote_engine::{
    Also, Choice, Meter, PROBE_BYTES_MAX, Plan, Questions, Runtime, Sheet, Snapshot, now_ms,
};

const TURNS_MAX: usize = 60;
const TRIALS_MAX: usize = 4;
const TESTS_MAX: usize = 8;
const LEADS_MAX: usize = 4;
const LEAD_TURNS_MAX: usize = 16;
const TITLE_BYTES_MAX: usize = 160;
const CLAIM_TEXT_CHARS_MAX: usize = 1024;
const SUMMARY_CHARS_MAX: usize = 600;
const MAX_TOKENS_DISCOVER: u32 = 1024;
const DRAFT_PROJECTION_CHARS_MAX: usize = 16 * 1024;
const JSON_OBJECT_TRIES_MAX: usize = 64;
const JSON_TEXT_BYTES_MAX: usize = 2 * REPLY_BYTES_MAX as usize;
const _: () = {
    assert!(CLAIM_TEXT_CHARS_MAX >= SUMMARY_CHARS_MAX);
    assert!(MAX_TOKENS_DISCOVER <= crate::catalog::TOKENS_MAX);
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
    trial: impl FnMut(&mut M, &Edit, &mut Sheet) -> Result<Option<Value>>,
) -> Result<Reply> {
    let is_mend = matches!(step, Step::Hunt)
        && sheet
            .correction
            .as_ref()
            .is_some_and(|c| c.get("prior").and_then(|p| p.get("repair_probe")).is_some());

    let (id, mut message) = context::prepare(step, plan, sheet, is_mend)?;
    let is_vote = matches!(step, Step::Judge(_) | Step::Review(_));
    let prefix = context::prefix(plan, snapshot, step)?;
    let knobs = plan.knobs;
    let task = Exchange {
        id,
        prefix: &prefix,
        max_turns: TURNS_MAX,
        effort: match step {
            Step::Judge(_) => [knobs.judge; 2],
            Step::Review(_) => [knobs.review; 2],
            Step::Repair(_) if message["correction"].is_null() => knobs.repair,
            Step::Repair(_) => [knobs.repair[1]; 2],
            _ => [knobs.hunt; 2],
        },
        spares: HUNTERS_GUARDS,
        plan,
        snapshot,
    };
    if is_vote {
        assert!(!is_mend);
        return panel::evaluate(model, step, task, &message, sheet);
    }
    let profile = resolve(id).context("unregistered model")?;
    sheet.meter.model = Some(id.to_owned());
    message["model_discipline"] = json!(profile.discipline());
    assert!(message["model_discipline"].is_string());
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

fn hunt(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
) -> Result<Option<Claim>> {
    let runtime = task.plan.recipe.runtime;
    let found = task.checked(model, stage, sheet, bench, |_, data, sheet: &mut Sheet| {
        let note = clean_summary(data["covered"].as_str().map(str::to_owned));
        sheet.covered = note.or(sheet.covered.take());
        Ok(finding(runtime, data))
    })??;
    sheet.thread.take_if(|_| !stage["correction"].is_null());
    Ok(found)
}

pub fn leads(
    model: &mut impl ModelProvider,
    (plan, snapshot): (&Plan, &Snapshot),
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
    asked: Questions,
) -> Result<()> {
    assert!(sheet.leads.is_empty());
    assert!(asked.more || asked.other.is_some());
    let (hunter, _) = sheet.thread.as_ref().context("missing conversation")?;
    let hunter = resolve(hunter).context("unregistered model")?;
    let task = Exchange {
        id: hunter.id,
        prefix: "",
        max_turns: LEAD_TURNS_MAX,
        effort: [plan.knobs.hunt; 2],
        spares: &[],
        plan,
        snapshot,
    };
    let check = |_: &mut _, data, _: &mut _| Ok(lead(plan, data));
    while asked.more
        && sheet.leads.len() < LEADS_MAX
        && let Some(lead) = task.checked(model, &json!({"more":true}), sheet, bench, check)??
    {
        sheet.leads.push(lead);
    }
    assert!(sheet.leads.len() <= LEADS_MAX);
    if let Some(lens) = asked.other {
        let mut stage = context::hunt(plan, lens, sheet);
        stage["model_discipline"] = json!(hunter.discipline());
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
        sheet
            .leads
            .extend(claim.map(|claim| (plan.target.clone(), claim)));
    }
    Ok(())
}

fn lead(plan: &Plan, mut data: Value) -> Result<Option<(String, Claim)>> {
    let found = data.get_mut("finding").and_then(Value::as_object_mut);
    let target = match found.and_then(|found| found.remove("target")) {
        Some(Value::String(path)) => path,
        _ => plan.target.clone(),
    };
    let target = repairable(plan, target)?;
    let claim = finding(plan.recipe.runtime, data)?;
    Ok(claim.map(|claim| (target, claim)))
}

fn repair<M: ModelProvider>(
    model: &mut M,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
    bench: Option<&Bench<'_>>,
    mut trial: impl FnMut(&mut M, &Edit, &mut Sheet) -> Result<Option<Value>>,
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
            _ => match trial(model, &edit, sheet)? {
                Some(evidence) => evidence,
                None => return Ok(Ok(Some(edit))),
            },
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
        .filter(|c| !c.is_control() || matches!(*c, ' ' | '\n'))
        .take(max)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn clean_summary(text: Option<String>) -> Option<String> {
    let text = text?;
    let clean: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(SUMMARY_CHARS_MAX)
        .collect();
    (!clean.is_empty()).then_some(clean)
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
    claim.claim = clean_text(claim.claim.take(), CLAIM_TEXT_CHARS_MAX);
    claim.evidence = clean_text(claim.evidence.take(), CLAIM_TEXT_CHARS_MAX);
    ensure!(
        claim.existing.is_none()
            && !claim.title.trim().is_empty()
            && claim.title.len() <= TITLE_BYTES_MAX
            && !claim.title.chars().any(char::is_control),
        "invalid title: expected one line of 1 to {TITLE_BYTES_MAX} bytes"
    );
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
) -> Result<Response> {
    assert_eq!(meter.model.as_deref(), Some(request.profile.id));
    assert!(request.profile.allows(request.effort));
    assert!((1..=request.profile.tokens_max).contains(&request.max_tokens));
    meter.started_ms = Some(now_ms()?);
    let started = std::time::Instant::now();
    let answer = model.complete(request);
    meter.duration_ms = u64::try_from(started.elapsed().as_millis()).ok();
    let usage = match &answer {
        Ok(value) => Some(value.usage),
        Err(_) => model.take_failure_usage(),
    };
    if let Some(usage) = usage {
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
#[serde(deny_unknown_fields)]
struct Selection {
    runtime: Runtime,
}

pub fn choose(
    model: &mut impl ModelProvider,
    options: &[Choice],
    meter: &mut Meter,
) -> Result<Runtime> {
    ensure!(!options.is_empty(), "no runtime choices");
    meter.model = Some(HUNTER.into());
    let profile = resolve(HUNTER).expect("registered discovery model");
    let messages = [
        Message::System(include_str!("../prompts/discover.txt").into()),
        Message::User(serde_json::to_string(options)?),
    ];
    let request = Request {
        profile,
        effort: profile.effort(Effort::Low, false),
        max_tokens: MAX_TOKENS_DISCOVER,
        messages: &messages,
        tools: Tools::Unavailable,
        can_test: false,
    };
    let reply = complete(model, request, meter)?;
    let parsed: Selection = serde_json::from_value(content(&reply.text, &reply.finish)?)
        .map_err(|_| anyhow::anyhow!("invalid runtime reply"))?;
    ensure!(
        options.iter().any(|o| o.runtime == parsed.runtime),
        "runtime outside discovered choices"
    );
    Ok(parsed.runtime)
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
        "model_discipline": resolve(FIXER).expect("registered reviewer").discipline(),
        "advisory": advisory_text,
    });
    sheet.meter.model = Some(FIXER.into());

    let data = Exchange {
        id: FIXER,
        prefix: &prefix,
        max_turns: TURNS_MAX,
        effort: [Effort::High; 2],
        spares: HUNTERS_GUARDS,
        plan,
        snapshot,
    }
    .run(model, &stage, sheet)?;
    match serde_json::from_value::<ReachVerdict>(data) {
        Ok(verdict) => Ok((verdict.reachable, clean_summary(verdict.reason))),
        Err(_) => Ok((true, Some("reachability verdict inconclusive".into()))),
    }
}
