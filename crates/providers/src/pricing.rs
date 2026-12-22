use serde_json::Value;
use std::collections::BTreeSet;
use symbiote_core::model_family;
use symbiote_engine::Meter;

pub const HUNTER: &str = "deepseek/deepseek-v4.1-flash-1214";
pub const FIXER: &str = "glm-5.3";
pub const ERGO: &str = "amazon/ergo";
pub const JUDGE_FLASH: &str = "glm-5.3-flash";
pub const SECOND: &str = "moonshotai/kimi-k3.1-pro";
pub const INKLING: &str = "thinkingmachines/inkling-2-mini";
pub const TIE: &str = "qwen/qwen4-35b-a3b";
pub const ALTERNATE: &str = "mimo-v2.6-flash";

pub const HUNTERS_BREAK: &[&str] = &[HUNTER, FIXER, SECOND, ERGO];
pub const HUNTERS_GUARDS: &[&str] = &[ERGO, FIXER, SECOND, HUNTER];

const PANEL: &[&str] = &[ERGO, FIXER, SECOND, HUNTER, INKLING, TIE, ALTERNATE];

fn price(model: &str) -> Option<[u64; 3]> {
    match model {
        HUNTER => Some([98, 2, 290]),
        FIXER => Some([393, 73, 1236]),
        ERGO => Some([765, 25, 2295]),
        JUDGE_FLASH => Some([65, 13, 217]),
        SECOND => Some([788, 93, 3940]),
        INKLING => Some([34, 6, 135]),
        TIE => Some([48, 2, 288]),
        ALTERNATE => Some([112, 2, 224]),
        _ => None,
    }
}

pub fn family(model: &str) -> Option<&'static str> {
    match model {
        HUNTER => Some("deepseek"),
        FIXER | JUDGE_FLASH => Some("glm"),
        ERGO => Some("ergo"),
        SECOND => Some("kimi"),
        INKLING => Some("inkling"),
        TIE => Some("qwen"),
        ALTERNATE => Some("mimo"),
        _ => None,
    }
}

pub fn panel(excluded_models: &[String]) -> Vec<&'static str> {
    let excluded: BTreeSet<&str> = excluded_models
        .iter()
        .map(|m| family(m).unwrap_or_else(|| model_family(m)))
        .collect();
    let mut chosen = Vec::with_capacity(PANEL.len());
    let mut used = BTreeSet::new();
    for &candidate in PANEL {
        let Some(fam) = family(candidate) else {
            continue;
        };
        if excluded.contains(fam) || !used.insert(fam) {
            continue;
        }
        chosen.push(candidate);
    }
    chosen
}

pub fn reasoning_effort(model: &str, low: bool) -> &'static str {
    if low {
        "low"
    } else if model == HUNTER {
        "medium"
    } else {
        "high"
    }
}

pub fn wrap_effort(model: &str) -> &'static str {
    match model {
        ERGO => "low",
        FIXER | JUDGE_FLASH | INKLING => "minimal",
        _ => "none",
    }
}

pub fn supports_tools(model: &str) -> bool {
    matches!(model, HUNTER | FIXER | SECOND | ERGO | INKLING)
}

pub fn discipline(model: &str) -> &'static str {
    match family(model) {
        Some("deepseek") => {
            "Work zero-shot without scripted chain-of-thought prose. Batch independent read_page and search_code tool calls in parallel; do not re-read unchanged spans and drop a lead after 2 checks without narrowing evidence."
        }
        Some("ergo") => {
            "Batch read_page and search_code tool calls to verify callers and guards directly. Keep rationale terse and citation-dense; when finished, emit one raw JSON object with zero prose, Markdown, or shell commands."
        }
        Some("glm") => {
            "Follow leading constraints strictly. Batch read_page and search_code tool calls to verify every symbol and caller directly before answering, and strip unrelated changes or debug residue from any patch."
        }
        Some("kimi") => {
            "Verify interprocedural callers, invariants, and sibling call sites directly using batched read_page and search_code tool calls before deciding. Keep verdicts and diffs minimal, citation-backed, and free of residue."
        }
        _ => {
            "Verify every cited file and symbol directly. Do not repeat identical reads or searches; return raw double-quoted JSON only."
        }
    }
}

fn valid_effort(model: &str, effort: &str) -> bool {
    match model {
        ERGO => matches!(effort, "low" | "medium" | "high"),
        FIXER | JUDGE_FLASH | INKLING => matches!(
            effort,
            "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        ),
        _ => matches!(
            effort,
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        ),
    }
}

pub fn allowed(request: &Value) -> bool {
    let Some(model) = request["model"].as_str() else {
        return false;
    };
    let effort_ok = match request.get("reasoning_effort") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_str().is_some_and(|e| valid_effort(model, e)),
    };
    price(model).is_some()
        && effort_ok
        && request.get("background").is_none_or(|v| v == false)
        && request["stream"].as_bool().is_some()
}

fn count(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

pub fn usage(model: &str, reply: &Value, meter: &mut Meter) -> Option<u64> {
    let usage = reply["response"]
        .get("usage")
        .filter(|v| !v.is_null())
        .unwrap_or(&reply["usage"]);
    meter.reported_usd = usage["cost_usd"]
        .as_f64()
        .or_else(|| usage["cost"].as_f64())
        .filter(|v| (0.0..=1e6).contains(v));
    meter.input_tokens = count(&usage["input_tokens"]).or_else(|| count(&usage["prompt_tokens"]));
    meter.output_tokens =
        count(&usage["output_tokens"]).or_else(|| count(&usage["completion_tokens"]));
    let out_details = [
        &usage["output_tokens_details"],
        &usage["completion_tokens_details"],
    ];
    meter.reasoning_tokens = out_details
        .iter()
        .find_map(|v| v.get("reasoning_tokens").filter(|n| !n.is_null()))
        .and_then(count);
    let input = meter.input_tokens?;
    let output = meter.output_tokens?;
    let details = [
        &usage["input_tokens_details"],
        &usage["prompt_tokens_details"],
    ];
    let cached = match details
        .iter()
        .find_map(|v| v.get("cached_tokens").filter(|n| !n.is_null()))
    {
        Some(n) => count(n).filter(|v| *v <= input)?,
        None => 0,
    };
    let [uncached_rate, cached_rate, output_rate] = price(model)?;
    let nano = u64::from(input - cached) * uncached_rate
        + match model {
            ERGO => (u64::from(cached) * 255).div_ceil(10),
            INKLING => (u64::from(cached) * 68).div_ceil(10),
            TIE => (u64::from(cached) * 24).div_ceil(10),
            ALTERNATE => (u64::from(cached) * 224).div_ceil(100),
            _ => u64::from(cached) * cached_rate,
        }
        + u64::from(output) * output_rate;
    meter.cached_tokens = Some(cached);
    meter.estimated_nano_usd = Some(nano);
    Some(nano)
}
