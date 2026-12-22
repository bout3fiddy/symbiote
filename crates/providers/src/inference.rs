mod context;
mod exchange;
mod panel;
mod stream;
mod tools;
mod transport;

use crate::{
    pricing::{FIXER, HUNTER, SECOND, discipline, reasoning_effort, usage},
    triage::Triage,
};
use anyhow::{Context, Result, bail, ensure};
use exchange::Exchange;
use serde::Deserialize;
use serde_json::{Value, json};
pub use stream::parse_sse;
use symbiote_core::triage::veto_probe;
use symbiote_core::{Claim, Edit, Reply, Step};
use symbiote_engine::{BudgetStop, Choice, Meter, PROBE_BYTES_MAX, Plan, Runtime, Snapshot};
pub use transport::{Boundless, check_key};

const REPLY_BYTES_MAX: u64 = 512 * 1024;
const HUNT_TURNS_MAX: usize = 60;
const MEND_TURNS_MAX: usize = 15;
const JUDGE_TURNS_MAX: usize = 18;
const REPAIR_TURNS_MAX: usize = 60;
const REVIEW_TURNS_MAX: usize = 18;
const TITLE_BYTES_MAX: usize = 160;
const CLAIM_TEXT_CHARS_MAX: usize = 1024;
const SUMMARY_CHARS_MAX: usize = 600;
const MAX_TOKENS_HUNT_REPAIR: u32 = 24_576;
const MAX_TOKENS_MEND: u32 = 16_384;
const MAX_TOKENS_PANEL: u32 = 12_288;
const MAX_TOKENS_DISCOVER: u32 = 1024;
const REASONING_ECHO_BYTES_MAX: usize = 64 * 1024;
const TOOL_CALLS_MAX: usize = 16;
const DRAFT_PROJECTION_CHARS_MAX: usize = 4096;
const JSON_OBJECT_TRIES_MAX: usize = 64;
const JSON_TEXT_BYTES_MAX: usize = 2 * REPLY_BYTES_MAX as usize;
const _: () = {
    assert!(CLAIM_TEXT_CHARS_MAX >= SUMMARY_CHARS_MAX);
    assert!(MAX_TOKENS_DISCOVER <= MAX_TOKENS_PANEL);
    assert!(MAX_TOKENS_PANEL <= MAX_TOKENS_HUNT_REPAIR);
    assert!(MAX_TOKENS_MEND <= MAX_TOKENS_HUNT_REPAIR);
    assert!(MEND_TURNS_MAX <= HUNT_TURNS_MAX);
    assert!(JUDGE_TURNS_MAX <= HUNT_TURNS_MAX);
    assert!(REVIEW_TURNS_MAX <= HUNT_TURNS_MAX);
    assert!(REPAIR_TURNS_MAX <= HUNT_TURNS_MAX);
    assert!(REASONING_ECHO_BYTES_MAX < REPLY_BYTES_MAX as usize);
    assert!(DRAFT_PROJECTION_CHARS_MAX * 4 <= REASONING_ECHO_BYTES_MAX);
};

pub trait Model {
    fn complete(&mut self, request: Value) -> Result<Value>;
    fn complete_follow_up(&mut self, request: Value) -> Result<Value> {
        self.complete(request)
    }

    fn take_reconciled_usd(&mut self) -> Option<f64> {
        None
    }

    fn run_parallel<T: Send>(
        &mut self,
        first: impl FnOnce(&mut Self) -> Result<T> + Send,
        second: impl FnOnce(&mut Self) -> Result<T> + Send,
    ) -> (Result<T>, Option<Result<T>>)
    where
        Self: Sized,
    {
        let r1 = first(self);
        if r1
            .as_ref()
            .is_err_and(|e| e.downcast_ref::<BudgetStop>().is_some())
        {
            return (r1, None);
        }
        (r1, Some(second(self)))
    }
}

pub fn ask_with_triage(
    model: &mut impl Model,
    triage: &mut impl Triage,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut Meter,
) -> Result<Reply> {
    let is_mend = matches!(step, Step::Hunt)
        && meter
            .correction
            .as_ref()
            .is_some_and(|c| c.get("prior").and_then(|p| p.get("repair_probe")).is_some());

    let context::Stage {
        id,
        mut message,
        turns,
        tokens,
    } = context::prepare(step, plan, meter, triage, is_mend)?;
    let (companions, low_first_turn) = context::companions(step, plan, snapshot, triage)?;
    let prefix = context::prefix(plan, snapshot, companions)?;
    let task = Exchange {
        id,
        prefix: &prefix,
        low_first_turn,
        follow_up: !matches!(step, Step::Hunt) || is_mend,
        max_turns: turns,
        max_tokens: tokens,
        plan,
        snapshot,
    };
    if matches!(step, Step::Judge(_) | Step::Review(_)) {
        assert!(task.follow_up);
        assert!(!is_mend);
        return panel::evaluate(model, step, task, &message, meter);
    }
    let model_id = if matches!(step, Step::Repair(_))
        && let Some(pinned) = meter.model.as_deref()
        && !pinned.is_empty()
    {
        pinned.to_owned()
    } else {
        meter.model = Some(id.into());
        id.to_owned()
    };
    if let Some(obj) = message.as_object_mut() {
        obj.insert("model_discipline".into(), json!(discipline(&model_id)));
    }

    let task = Exchange {
        id: &model_id,
        ..task
    };
    assert_eq!(meter.model.as_deref(), Some(model_id.as_str()));
    assert_eq!(task.follow_up, matches!(step, Step::Repair(_)) || is_mend);
    assert!(message["model_discipline"].is_string());
    let data = task.run(model, &message, meter)?;
    match step {
        Step::Hunt => hunt(model, triage, task, &message, data, meter),
        Step::Repair(_) => repair(data, plan, snapshot, meter),
        _ => bail!("invalid response stage"),
    }
}

fn hunt(
    model: &mut impl Model,
    triage: &mut impl Triage,
    task: Exchange<'_>,
    stage: &Value,
    data: Value,
    meter: &mut Meter,
) -> Result<Reply> {
    let plan = task.plan;
    if let Some(note) = clean_summary(data["covered"].as_str().map(str::to_owned)) {
        meter.covered = Some(note);
    }
    let found = match finding(plan.recipe.runtime, data.clone()) {
        Ok(found) => found,
        Err(why) => {
            let fix_stage = schema_correction(stage, data, why);
            let repaired = Exchange {
                low_first_turn: true,
                follow_up: true,
                max_turns: 0,
                max_tokens: MAX_TOKENS_MEND,
                ..task
            }
            .run(model, &fix_stage, meter)?;
            if let Some(note) = clean_summary(repaired["covered"].as_str().map(str::to_owned)) {
                meter.covered = Some(note);
            }
            finding(plan.recipe.runtime, repaired)?
        }
    };
    if let Some(claim) = &found
        && let Some(scores) = triage.screen_probe(&plan.target, &claim.probe)
        && let Some(veto) = veto_probe(scores)
    {
        let mut retry_stage = stage.clone();
        if let Some(obj) = retry_stage.as_object_mut() {
            obj.insert(
                "correction".into(),
                json!({"triage_veto": veto, "prior_probe": claim.probe}),
            );
        }

        let mended = Exchange {
            low_first_turn: false,
            follow_up: true,
            max_turns: MEND_TURNS_MAX,
            max_tokens: MAX_TOKENS_MEND,
            ..task
        }
        .run(model, &retry_stage, meter)?;
        if let Some(note) = clean_summary(mended["covered"].as_str().map(str::to_owned)) {
            meter.covered = Some(note);
        }
        return Ok(Reply::Hunt(finding(plan.recipe.runtime, mended)?));
    }
    Ok(Reply::Hunt(found))
}

fn schema_correction(stage: &Value, data: Value, why: anyhow::Error) -> Value {
    let prior: String = data
        .to_string()
        .chars()
        .take(DRAFT_PROJECTION_CHARS_MAX)
        .collect();
    let mut fix_stage = stage.clone();
    if let Some(obj) = fix_stage.as_object_mut() {
        obj.insert(
            "correction".into(),
            json!({
                "schema_error": format!("{why}"),
                "prior_reply": prior,
                "instruction": "Re-emit ONLY valid JSON: \
                    {\"finding\":null,\"covered\":\"...\"} or \
                    {\"finding\":{\"title\":\"...\",\"probe\":\"...\"},\
                    \"covered\":\"...\"} matching probe_format."
            }),
        );
    }

    assert!(prior.len() <= DRAFT_PROJECTION_CHARS_MAX * 4);
    assert!(fix_stage["correction"]["schema_error"].is_string());
    fix_stage
}

fn repair(data: Value, plan: &Plan, snapshot: &Snapshot, meter: &mut Meter) -> Result<Reply> {
    match serde_json::from_value::<Edit>(data) {
        Ok(mut edit) => {
            edit.invariant =
                clean_summary(edit.invariant.take()).map(|s| s.chars().take(400).collect());
            match snapshot.try_patched(plan, &edit) {
                Ok(_) => Ok(Reply::Repair(Some(edit))),
                Err(why) => {
                    meter.reason = Some("invalid_edit".into());
                    meter.correction = Some(json!({"patch_error": why}));
                    Ok(Reply::Repair(None))
                }
            }
        }
        Err(_) => {
            meter.reason = Some("invalid_edit".into());
            meter.correction = Some(json!({"patch_error": "invalid edit JSON schema"}));
            Ok(Reply::Repair(None))
        }
    }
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
            bail!("invalid finding");
        }
    } else {
        bail!("invalid finding");
    };
    let mut claim: Claim =
        serde_json::from_value(raw).map_err(|_| anyhow::anyhow!("invalid claim"))?;
    claim.claim = clean_text(claim.claim.take(), CLAIM_TEXT_CHARS_MAX);
    claim.evidence = clean_text(claim.evidence.take(), CLAIM_TEXT_CHARS_MAX);
    ensure!(
        claim.existing.is_none()
            && !claim.title.trim().is_empty()
            && claim.title.len() <= TITLE_BYTES_MAX
            && !claim.title.chars().any(char::is_control),
        "invalid title"
    );
    ensure!(
        claim.probe.len() <= PROBE_BYTES_MAX
            && !claim.probe.trim().is_empty()
            && matches_format(runtime, &claim.probe)
            && !claim.probe.contains('\0'),
        "invalid probe"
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

fn content(value: &Value) -> Result<Value> {
    let choice = &value["choices"][0];
    ensure!(choice["finish_reason"] == "stop", "incomplete inference");
    let text = choice["message"]["content"]
        .as_str()
        .context("missing model output")?;
    extract_json(text).context("expected JSON from model")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    runtime: Runtime,
}

pub fn choose(model: &mut impl Model, options: &[Choice], meter: &mut Meter) -> Result<Runtime> {
    ensure!(!options.is_empty(), "no runtime choices");
    meter.model = Some(HUNTER.into());
    let reply = model.complete_follow_up(json!({
        "model": HUNTER,
        "stream": false,
        "reasoning_effort": reasoning_effort(HUNTER, true),
        "max_tokens": MAX_TOKENS_DISCOVER,
        "messages": [
            {"role": "system", "content": include_str!("../prompts/discover.txt")},
            {"role": "user", "content": serde_json::to_string(options)?}
        ]
    }));
    if let Ok(value) = &reply {
        usage(HUNTER, value, meter);
    } else {
        meter.reason = Some("provider_failure".into());
    }
    if let Some(cost) = model.take_reconciled_usd() {
        meter.reported_usd = Some(cost);
    }
    let reply = reply?;
    let parsed: Selection = serde_json::from_value(content(&reply)?)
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
    model: &mut impl Model,
    advisory: &symbiote_core::advisory::AdvisoryRecord,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut Meter,
) -> Result<(bool, Option<String>)> {
    let prefix = json!({
        "runtime": plan.recipe.runtime,
        "catalog": plan.context.iter().enumerate().collect::<Vec<_>>(),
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
        "model_discipline": discipline(FIXER),
        "advisory": advisory_text,
    });
    meter.model = Some(FIXER.into());

    let data = Exchange {
        id: FIXER,
        prefix: &prefix,
        low_first_turn: false,
        follow_up: true,
        max_turns: JUDGE_TURNS_MAX,
        max_tokens: MAX_TOKENS_PANEL,
        plan,
        snapshot,
    }
    .run(model, &stage, meter)?;
    match serde_json::from_value::<ReachVerdict>(data) {
        Ok(verdict) => Ok((verdict.reachable, clean_summary(verdict.reason))),
        Err(_) => Ok((true, Some("reachability verdict inconclusive".into()))),
    }
}

fn format_for(rt: Runtime) -> &'static str {
    match rt {
        Runtime::Bun => include_str!("../prompts/bun.txt"),
        Runtime::Node => include_str!("../prompts/node.txt"),
        Runtime::Rust => include_str!("../prompts/rust.txt"),
        Runtime::Go => include_str!("../prompts/go.txt"),
        Runtime::Python => include_str!("../prompts/python.txt"),
        Runtime::Zig => include_str!("../prompts/zig.txt"),
        Runtime::Custom => include_str!("../prompts/custom.txt"),
    }
}

fn matches_format(rt: Runtime, probe: &str) -> bool {
    match rt {
        Runtime::Bun => probe.contains("bun:test") && probe.contains("expect("),
        Runtime::Node => {
            probe.contains("node:test")
                && probe.contains("strictEqual")
                && probe.contains("symbiote_probe")
        }
        Runtime::Rust => probe.contains("symbiote_probe") && probe.contains("assert_eq!"),
        Runtime::Go => probe.contains("TestSymbiote") && probe.contains("symbiote: "),
        Runtime::Python => probe.lines().any(|line| line.starts_with("assert ")),
        Runtime::Zig => probe.contains("symbiote_probe") && probe.contains("expectEqual("),
        Runtime::Custom => true,
    }
}
