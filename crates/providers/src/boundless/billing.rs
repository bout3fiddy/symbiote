use crate::{catalog::Profile, model::Usage};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use symbiote_core::request::Listed;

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

pub fn listed(profile: Profile, list: &Value) -> Result<Vec<(Listed, Usage)>> {
    let rows = list["data"].as_array();
    let whole = rows.filter(|_| list["has_more"] == false);
    let rows = whole.context("unreadable request list")?;
    let same = rows.iter().filter(|row| row["model"] == profile.id);
    let read: Option<Vec<_>> = same.map(|row| read_row(profile, row)).collect();
    let read = read.context("unreadable request list")?;
    assert!(read.len() <= rows.len());
    Ok(read)
}

fn read_row(profile: Profile, row: &Value) -> Option<(Listed, Usage)> {
    let input = row["input_tokens"].as_u64()?;
    let cached = row["cached_tokens"].as_u64();
    let usage = usage(
        profile,
        &json!({"usage": {
            "input_tokens": input,
            "output_tokens": row["output_tokens"].as_u64()?,
            "input_tokens_details": {"cached_tokens": cached.or((input == 0).then_some(0))?},
            "output_tokens_details": {"reasoning_tokens": row["reasoning_tokens"]},
        }}),
    );
    let start_ms = started_ms(row)?;
    let listed = Listed {
        id: row["id"].as_str().filter(|id| !id.is_empty())?.to_owned(),
        start_ms,
        end_ms: start_ms.checked_add(row["duration_ms"].as_u64()?)?,
        nano_usd: usage.estimated_nano_usd?,
    };
    assert!(listed.end_ms >= start_ms);
    Some((listed, usage))
}

fn started_ms(row: &Value) -> Option<u64> {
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
    Some(seconds * 1000 + ms)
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
