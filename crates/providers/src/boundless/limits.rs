use symbiote_core::pace::{RateHints, Refusal};

fn header_param(item: &str, key: &str) -> Option<u64> {
    assert!(!key.is_empty());
    assert!(!key.contains('='));
    for part in item.split(';').skip(1) {
        let part = part.trim();
        if let Some(val) = part.strip_prefix(key).and_then(|s| s.strip_prefix('=')) {
            return val.trim().parse::<u64>().ok();
        }
    }
    None
}

pub fn parse_ratelimit(policy: Option<&str>, limit: Option<&str>) -> RateHints {
    let mut hints = RateHints::default();
    if let Some(p) = policy {
        for item in p.split(',') {
            let name = item
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_ascii_lowercase();
            if name == "concurrency"
                && let Some(q) = header_param(item, "q")
                && let Ok(cap) = u32::try_from(q)
                && cap > 0
            {
                hints.concurrency_cap = Some(cap);
            }
        }
    }
    if let Some(l) = limit {
        for item in l.split(',') {
            let name = item
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .to_ascii_lowercase();
            if let Some(r) = header_param(item, "r")
                && let Ok(rem) = u32::try_from(r)
            {
                hints.min_remaining = Some(hints.min_remaining.map_or(rem, |m| m.min(rem)));
                if rem == 0 && matches!(name.as_str(), "concurrency" | "requests" | "throughput") {
                    hints.window_exhausted = true;
                }
                if rem <= 1
                    && let Some(t) = header_param(item, "t")
                {
                    hints.reset_secs = Some(hints.reset_secs.map_or(t, |cur| cur.max(t)));
                }
            }
        }
    }
    if hints.window_exhausted {
        assert_eq!(hints.min_remaining, Some(0));
    }
    if hints.reset_secs.is_some() {
        assert!(hints.min_remaining.is_some_and(|remaining| remaining <= 1));
    }
    hints
}

pub fn refusal(seconds: u64, limited: bool, message: &str) -> Refusal {
    let said = message.to_ascii_lowercase();
    let reason = said.split("need more").next().unwrap_or_default();
    let names = |words: &[&str]| words.iter().any(|word| reason.contains(word));
    let kind = if limited || names(&["at once", "concurren", "in-flight", "in flight"]) {
        Refusal::Concurrency
    } else if seconds > 1 && !names(&["per second", "burst", "capacity"]) {
        Refusal::Allowance
    } else {
        Refusal::Other
    };
    assert!(!limited || kind == Refusal::Concurrency);
    assert!(seconds > 1 || kind != Refusal::Allowance);
    kind
}
