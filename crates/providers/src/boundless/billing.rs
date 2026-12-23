use crate::{catalog::Profile, model::Usage};
use serde_json::Value;

const TOKEN_BYTES: usize = 4;

pub(super) fn usage(profile: Profile, reply: &Value) -> Usage {
    let mut usage = Usage::default();
    usage.estimated_nano_usd = populate(profile, reply, &mut usage);
    assert_eq!(
        usage.cached_tokens.is_some(),
        usage.estimated_nano_usd.is_some()
    );
    if let Some(cached) = usage.cached_tokens {
        assert!(usage.input_tokens.is_some_and(|count| cached <= count));
        assert!(usage.output_tokens.is_some());
    }
    usage
}

pub fn abandoned(profile: Profile, sent_bytes: usize, received_bytes: usize) -> Option<Usage> {
    let input = u32::try_from(sent_bytes / TOKEN_BYTES).ok()?;
    let output = u32::try_from(received_bytes / TOKEN_BYTES).ok()?;
    assert!(input as usize <= sent_bytes);
    let spent = profile.estimate_nano_usd(input, 0, output)?;
    assert!(spent > 0 || input == 0);
    Some(Usage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        cached_tokens: Some(0),
        estimated_nano_usd: Some(spent),
        ..Default::default()
    })
}

fn count(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn populate(profile: Profile, reply: &Value, meter: &mut Usage) -> Option<u64> {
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

    meter.cached_tokens = Some(cached);
    profile.estimate_nano_usd(input, cached, output)
}
