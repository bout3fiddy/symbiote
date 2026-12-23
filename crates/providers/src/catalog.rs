use crate::model::{Effort, Tools};
use std::collections::BTreeSet;
use symbiote_core::{knobs::Writer, model_family};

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
pub(crate) const JUDGES: &[&str] = &[HUNTER, FIXER, ERGO, SECOND];
pub(crate) const REVIEWERS: &[&str] = &[ERGO, SECOND, HUNTER, FIXER];

pub(crate) const PANEL: &[&str] = &[ERGO, FIXER, SECOND, HUNTER, INKLING, TIE, ALTERNATE];

const RATE_NANO_USD_MAX: u64 = 4_000;
const HUNDREDTHS_PER_NANO: u64 = 100;
const _: () = {
    assert!(!HUNTERS_BREAK.is_empty());
    assert!(HUNTERS_BREAK.len() == HUNTERS_GUARDS.len());
    assert!(JUDGES.len() == REVIEWERS.len());
    assert!(PANEL.len() >= HUNTERS_BREAK.len() + 3);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / HUNDREDTHS_PER_NANO);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / 2);
};

pub const TOKENS_MAX: u32 = 131_072;
pub const CONTEXT_BYTES_MAX: usize = 1024 * 1024;
pub const PAYLOAD_BYTES_MAX: usize = 1808 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub id: &'static str,
    pub family: &'static str,
    pub tools: bool,
    pub tokens_max: u32,
    pub context_bytes_max: usize,
    wrap: Effort,
    input_nano: u64,
    cached_hundredths: u64,
    output_nano: u64,
}

pub fn author(writer: Writer) -> &'static str {
    let id = match writer {
        Writer::Ergo => ERGO,
        Writer::Kimi => SECOND,
        Writer::Glm => FIXER,
        Writer::Deepseek => HUNTER,
    };
    assert!(PANEL.contains(&id));
    id
}

pub fn resolve(id: &str) -> Option<Profile> {
    use Effort::{Low, Minimal};
    let (id, family, tools, wrap, rates) = match id {
        HUNTER => (HUNTER, "deepseek", true, Effort::None, [98, 200, 290]),
        FIXER => (FIXER, "glm", true, Minimal, [393, 7300, 1236]),
        ERGO => (ERGO, "ergo", true, Low, [765, 2550, 2295]),
        JUDGE_FLASH => (JUDGE_FLASH, "glm", false, Minimal, [65, 1300, 217]),
        SECOND => (SECOND, "kimi", true, Effort::None, [788, 9300, 3940]),
        INKLING => (INKLING, "inkling", true, Minimal, [34, 680, 135]),
        TIE => (TIE, "qwen", false, Effort::None, [48, 240, 288]),
        ALTERNATE => (ALTERNATE, "mimo", false, Effort::None, [112, 224, 224]),
        _ => return None,
    };
    let [input_nano, cached_hundredths, output_nano] = rates;
    assert_eq!(model_family(id), family);
    assert!(input_nano <= RATE_NANO_USD_MAX);
    assert!(output_nano <= RATE_NANO_USD_MAX);
    assert!(output_nano >= input_nano);
    assert!(cached_hundredths > 0);
    assert!(cached_hundredths < input_nano * HUNDREDTHS_PER_NANO);
    assert!(tools || !HUNTERS_BREAK.contains(&id));
    assert!(tools || !HUNTERS_GUARDS.contains(&id));
    Some(Profile {
        id,
        family,
        tools,
        wrap,
        input_nano,
        cached_hundredths,
        output_nano,
        tokens_max: TOKENS_MAX,
        context_bytes_max: PAYLOAD_BYTES_MAX,
    })
}

impl Profile {
    pub fn allows(self, effort: Effort) -> bool {
        use Effort::{High, Low, Medium, Minimal};
        match self.wrap {
            Low => matches!(effort, Low | Medium | High),
            Minimal => effort != Effort::None,
            Effort::None => true,
            _ => unreachable!("invalid minimum effort"),
        }
    }

    pub fn effort(self, wanted: Effort, wrapping: bool) -> Effort {
        let effort = if wrapping { self.wrap } else { wanted };
        assert!(self.allows(effort));
        assert!(!wrapping || !matches!(effort, Effort::High | Effort::ExtraHigh | Effort::Max));
        assert!(wrapping || effort == wanted);
        effort
    }

    pub fn tools_for(self, wrapping: bool) -> Tools {
        let mode = if !self.tools {
            Tools::Unavailable
        } else if wrapping {
            Tools::Disabled
        } else {
            Tools::Enabled
        };
        assert_eq!(mode == Tools::Unavailable, !self.tools);
        assert!(!wrapping || mode != Tools::Enabled);
        mode
    }

    pub fn estimate_nano_usd(self, input: u32, cached: u32, output: u32) -> Option<u64> {
        if cached > input {
            return None;
        }
        let discounted = u64::from(cached) * self.cached_hundredths;
        let cached_nano = discounted.div_ceil(HUNDREDTHS_PER_NANO);
        assert!(cached_nano * HUNDREDTHS_PER_NANO >= discounted);
        assert!(cached_nano * HUNDREDTHS_PER_NANO - discounted < HUNDREDTHS_PER_NANO);
        let input_nano = u64::from(input - cached) * self.input_nano + cached_nano;
        let output_nano = u64::from(output) * self.output_nano;
        assert!(input_nano <= u64::from(input) * self.input_nano);
        let nano = input_nano + output_nano;
        assert_eq!(nano == 0, input == 0 && output == 0);
        assert!(nano >= output_nano);

        Some(nano)
    }

    pub fn discipline(self) -> &'static str {
        let prompt = match self.family {
            "deepseek" => {
                "Work zero-shot without scripted chain-of-thought prose. Batch independent \
                read_page and search_code tool calls in parallel; do not re-read unchanged spans \
                and drop a lead after 2 checks without narrowing evidence."
            }
            "ergo" => {
                "Batch read_page and search_code tool calls to verify callers and guards directly. \
                Keep rationale terse and citation-dense; when finished, emit one raw JSON object \
                with zero prose, Markdown, or shell commands."
            }
            "glm" => {
                "Follow leading constraints strictly. Batch read_page and search_code tool calls \
                to verify every symbol and caller directly before answering, and strip unrelated \
                changes or debug residue from any patch."
            }
            "kimi" => {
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
}

pub fn panel(excluded_models: &[String]) -> Vec<&'static str> {
    let excluded: BTreeSet<&str> = excluded_models
        .iter()
        .map(|m| {
            resolve(m)
                .map(|p| p.family)
                .unwrap_or_else(|| model_family(m))
        })
        .collect();
    let mut chosen = Vec::with_capacity(PANEL.len());
    let mut used = BTreeSet::new();
    for &candidate in PANEL {
        let fam = resolve(candidate).expect("registered panel member").family;
        assert_eq!(model_family(candidate), fam);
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
