use crate::{catalog::Profile, model::Usage};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use symbiote_core::pace::Sent;

const DAYS_TO_1970: u64 = 719_469;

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

pub fn listed(profile: Profile, list: &Value, sent: &Sent) -> Result<Option<Usage>> {
    assert_eq!(profile.id, sent.model);
    let rows = list["data"].as_array().context("unreadable request list")?;
    let same = rows.iter().filter(|row| row["model"] == profile.id);
    let ends = same.map(|row| Some((ended_ms(row)?, row)));
    let ends: Vec<_> = ends
        .collect::<Option<_>>()
        .context("unreadable request list")?;
    let near = ends
        .iter()
        .filter_map(|(end_ms, row)| Some((sent.off_ms(*end_ms)?, row)));
    let told = near.min_by_key(|(off_ms, _)| *off_ms).map(|(_, row)| {
        json!({"usage": {
            "input_tokens": row["input_tokens"],
            "output_tokens": row["output_tokens"],
            "input_tokens_details": {"cached_tokens": row["cached_tokens"]},
            "output_tokens_details": {"reasoning_tokens": row["reasoning_tokens"]},
        }})
    });
    assert!(told.is_none() || !rows.is_empty());
    Ok(told.map(|told| usage(profile, &told)))
}

fn ended_ms(row: &Value) -> Option<u64> {
    let stamp = row["created_at"]
        .as_str()
        .filter(|text| text.ends_with('Z'))?;
    let number = |from: usize, to: usize| stamp.get(from..to)?.parse::<u64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute) = (number(11, 13)?, number(14, 16)?);
    let (second, ms) = (number(17, 19)?, number(20, 23)?);
    if year <= 1970 || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let months = (month + 9) % 12;
    let years = year - months / 10;
    let leap_days = years / 4 - years / 100 + years / 400;
    let days = 365 * years + leap_days + (153 * months + 2) / 5 + day - DAYS_TO_1970;
    assert!(months < 12);
    assert!(days >= 365);
    let seconds = ((days * 24 + hour) * 60 + minute) * 60 + second;
    row["duration_ms"]
        .as_u64()?
        .checked_add(seconds * 1000 + ms)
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

    assert!(cached <= input);
    meter.cached_tokens = Some(cached);
    profile.estimate_nano_usd(input, cached, output)
}
