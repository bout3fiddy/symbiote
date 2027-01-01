use crate::model::Effort;
use symbiote_core::model_family;

pub const ERGO: &str = "amazon/ergo";
pub const GLM: &str = "glm-5.3";
pub const KIMI: &str = "moonshotai/kimi-k3.1-pro";
pub const DEEPSEEK: &str = "deepseek/deepseek-v4.1-flash-1214";
pub const INKLING: &str = "thinkingmachines/inkling-2-mini";
pub const QWEN: &str = "qwen/qwen4-35b-a3b";
pub const MIMO: &str = "mimo-v2.6-flash";
pub const GLM_FLASH: &str = "glm-5.3-flash";

pub const MODELS: &[&str] = &[ERGO, GLM, KIMI, DEEPSEEK, INKLING, QWEN, MIMO, GLM_FLASH];

pub const GRANTS: &[symbiote_engine::Grant] = &[symbiote_engine::Grant {
    start: symbiote_engine::Search::Map,
    tier,
}];

const RATE_NANO_USD_MAX: u64 = 4_000;
const HUNDREDTHS_PER_NANO: u64 = 100;
const _: () = {
    assert!(MODELS.len() == 8);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / HUNDREDTHS_PER_NANO);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / 2);
};

pub const TOKENS_MAX: u32 = 131_072;
pub use symbiote_engine::CONTEXT_BYTES_MAX;
pub const PAYLOAD_BYTES_MAX: usize = 1808 * 1024;
pub const REQUEST_BYTES_MAX: usize = 2 * 1024 * 1024;
const _: () = {
    assert!(CONTEXT_BYTES_MAX < PAYLOAD_BYTES_MAX);
    assert!(PAYLOAD_BYTES_MAX < REQUEST_BYTES_MAX);
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub id: &'static str,
    pub tier: u8,
    pub tokens_max: u32,
    pub context_bytes_max: usize,
    wrap: Effort,
    input_nano: u64,
    cached_hundredths: u64,
    output_nano: u64,
}

pub fn tier(id: &str) -> u8 {
    assert!(!id.is_empty());
    let level = resolve(id).map_or(0, |profile| profile.tier);
    assert!(level <= 1);
    level
}

pub fn resolve(id: &str) -> Option<Profile> {
    use Effort::{Low, Minimal};
    let id = *MODELS.iter().find(|model| **model == id)?;
    let (tier, wrap, rates) = match id {
        ERGO => (1, Low, [765, 2550, 2295]),
        GLM => (1, Minimal, [393, 7300, 1236]),
        KIMI => (1, Effort::None, [788, 9300, 3940]),
        DEEPSEEK => (0, Effort::None, [98, 200, 290]),
        INKLING => (0, Minimal, [34, 680, 135]),
        QWEN => (0, Effort::None, [48, 240, 288]),
        MIMO => (0, Effort::None, [112, 224, 224]),
        GLM_FLASH => (0, Minimal, [65, 1300, 217]),
        _ => unreachable!("a model without rates"),
    };
    let [input_nano, cached_hundredths, output_nano] = rates;
    assert!(input_nano <= RATE_NANO_USD_MAX);
    assert!(output_nano <= RATE_NANO_USD_MAX);
    assert!(output_nano >= input_nano);
    assert!(cached_hundredths > 0);
    assert!(cached_hundredths < input_nano * HUNDREDTHS_PER_NANO);
    Some(Profile {
        id,
        tier,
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

    pub fn effort(self, wanted: Effort, is_brief: bool) -> Effort {
        let effort = if is_brief { self.wrap } else { wanted };
        assert!(self.allows(effort));
        assert!(!is_brief || !matches!(effort, Effort::High | Effort::ExtraHigh | Effort::Max));
        assert!(is_brief || effort == wanted);
        effort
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
        let prompt = match model_family(self.id) {
            "deepseek" => {
                "Work zero-shot without scripted chain-of-thought prose. Do not re-read \
                unchanged spans and drop a lead after 2 checks without narrowing evidence."
            }
            "ergo" => {
                "Keep rationale terse and citation-dense; when finished, emit one raw JSON \
                object with zero prose or Markdown."
            }
            "glm" => {
                "Follow leading constraints strictly. Strip unrelated changes or debug residue \
                from any patch."
            }
            "kimi" => "Keep verdicts and diffs minimal, citation-backed, and free of residue.",
            _ => "Do not repeat identical reads or searches; return raw double-quoted JSON only.",
        };
        assert!(prompt.is_ascii());
        assert!(prompt.len() <= 256);
        prompt
    }
}
