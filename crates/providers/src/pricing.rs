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

const RATE_NANO_USD_MAX: u64 = 4_000;
const HUNDREDTHS_PER_NANO: u64 = 100;
const _: () = {
    assert!(!HUNTERS_BREAK.is_empty());
    assert!(HUNTERS_BREAK.len() == HUNTERS_GUARDS.len());
    assert!(PANEL.len() >= HUNTERS_BREAK.len() + 3);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / HUNDREDTHS_PER_NANO);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / 2);
};

struct Rates {
    input_nano: u64,
    cached_hundredths: u64,
    output_nano: u64,
}

fn price(model: &str) -> Option<Rates> {
    let [input_nano, cached_hundredths, output_nano] = match model {
        HUNTER => [98, 200, 290],
        FIXER => [393, 7300, 1236],
        ERGO => [765, 2550, 2295],
        JUDGE_FLASH => [65, 1300, 217],
        SECOND => [788, 9300, 3940],
        INKLING => [34, 680, 135],
        TIE => [48, 240, 288],
        ALTERNATE => [112, 224, 224],
        _ => return None,
    };
    assert!(input_nano <= RATE_NANO_USD_MAX);
    assert!(output_nano <= RATE_NANO_USD_MAX);
    assert!(output_nano >= input_nano);
    assert!(cached_hundredths > 0);
    assert!(cached_hundredths < input_nano * HUNDREDTHS_PER_NANO);
    Some(Rates {
        input_nano,
        cached_hundredths,
        output_nano,
    })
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
        let fam = family(candidate).expect("panel must have a family");
        assert_eq!(model_family(candidate), fam);
        assert!(price(candidate).is_some());
        if excluded.contains(fam) || !used.insert(fam) {
            continue;
        }
        chosen.push(candidate);
    }
    assert_eq!(chosen.len(), used.len());
    assert!(used.is_disjoint(&excluded));
    assert!(chosen.len() <= PANEL.len());
    chosen
}

pub fn reasoning_effort(model: &str, low: bool) -> &'static str {
    let effort = if low {
        "low"
    } else if model == HUNTER {
        "medium"
    } else {
        "high"
    };
    assert!(valid_effort(model, effort));
    assert_eq!(effort == "low", low);
    effort
}

pub fn wrap_effort(model: &str) -> &'static str {
    let effort = match model {
        ERGO => "low",
        FIXER | JUDGE_FLASH | INKLING => "minimal",
        _ => "none",
    };
    assert!(valid_effort(model, effort));
    assert!(!matches!(effort, "high" | "xhigh" | "max"));
    effort
}

pub fn supports_tools(model: &str) -> bool {
    let supported = matches!(model, HUNTER | FIXER | SECOND | ERGO | INKLING);
    assert!(!supported || price(model).is_some());
    assert!(!HUNTERS_BREAK.contains(&model) || supported);
    assert!(!HUNTERS_GUARDS.contains(&model) || supported);
    supported
}

pub fn discipline(model: &str) -> &'static str {
    let prompt = match family(model) {
        Some("deepseek") => {
            "Work zero-shot without scripted chain-of-thought prose. Batch independent read_page \
                and search_code tool calls in parallel; do not re-read unchanged spans and drop a \
                lead after 2 checks without narrowing evidence."
        }
        Some("ergo") => {
            "Batch read_page and search_code tool calls to verify callers and guards directly. \
                Keep rationale terse and citation-dense; when finished, emit one raw JSON object \
                with zero prose, Markdown, or shell commands."
        }
        Some("glm") => {
            "Follow leading constraints strictly. Batch read_page and search_code tool calls to \
                verify every symbol and caller directly before answering, and strip unrelated \
                changes or debug residue from any patch."
        }
        Some("kimi") => {
            "Verify interprocedural callers, invariants, and sibling call sites directly using \
                batched read_page and search_code tool calls before deciding. Keep verdicts and \
                diffs minimal, citation-backed, and free of residue."
        }
        _ => {
            "Verify every cited file and symbol directly. Do not repeat identical reads or \
                searches; return raw double-quoted JSON only."
        }
    };
    assert!(prompt.is_ascii());
    assert!(prompt.len() <= 256);
    prompt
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
    let allowed = price(model).is_some()
        && effort_ok
        && request.get("background").is_none_or(|v| v == false)
        && request["stream"].as_bool().is_some();
    if allowed {
        assert!(family(model).is_some());
        assert_ne!(request.get("background"), Some(&Value::Bool(true)));
    }
    allowed
}

fn count(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

pub fn usage(model: &str, reply: &Value, meter: &mut Meter) -> Option<u64> {
    meter.cached_tokens = None;
    meter.estimated_nano_usd = None;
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
    let rates = price(model)?;
    let discounted = u64::from(cached) * rates.cached_hundredths;
    let cached_nano = discounted.div_ceil(HUNDREDTHS_PER_NANO);
    assert!(cached_nano * HUNDREDTHS_PER_NANO >= discounted);
    assert!(cached_nano * HUNDREDTHS_PER_NANO - discounted < HUNDREDTHS_PER_NANO);
    let input_nano = u64::from(input - cached) * rates.input_nano + cached_nano;
    let output_nano = u64::from(output) * rates.output_nano;
    assert!(input_nano <= u64::from(input) * rates.input_nano);
    let nano = input_nano + output_nano;
    assert_eq!(nano == 0, input == 0 && output == 0);
    assert!(nano >= output_nano);
    meter.cached_tokens = Some(cached);
    meter.estimated_nano_usd = Some(nano);
    Some(nano)
}
