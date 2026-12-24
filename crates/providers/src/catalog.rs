use crate::model::Effort;
use symbiote_core::{knobs::Writer, model_family};

pub const ERGO: &str = "amazon/ergo";
pub const GLM: &str = "glm-5.3";
pub const KIMI: &str = "moonshotai/kimi-k3.1-pro";
pub const DEEPSEEK: &str = "deepseek/deepseek-v4.1-flash-1214";
pub const INKLING: &str = "thinkingmachines/inkling-2-mini";
pub const QWEN: &str = "qwen/qwen4-35b-a3b";
pub const MIMO: &str = "mimo-v2.6-flash";
pub const GLM_FLASH: &str = "glm-5.3-flash";

pub const MODELS: &[&str] = &[ERGO, GLM, KIMI, DEEPSEEK, INKLING, QWEN, MIMO, GLM_FLASH];

const RATE_NANO_USD_MAX: u64 = 4_000;
const HUNDREDTHS_PER_NANO: u64 = 100;
const _: () = {
    assert!(MODELS.len() == 8);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / HUNDREDTHS_PER_NANO);
    assert!(u32::MAX as u64 <= u64::MAX / RATE_NANO_USD_MAX / 2);
};

pub const TOKENS_MAX: u32 = 131_072;
pub const CONTEXT_BYTES_MAX: usize = 1024 * 1024;
pub const PAYLOAD_BYTES_MAX: usize = 1808 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub id: &'static str,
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
        Writer::Kimi => KIMI,
        Writer::Glm => GLM,
        Writer::Deepseek => DEEPSEEK,
    };
    assert!(MODELS.contains(&id));
    id
}

pub fn resolve(id: &str) -> Option<Profile> {
    use Effort::{Low, Minimal};
    let id = *MODELS.iter().find(|model| **model == id)?;
    let (wrap, rates) = match id {
        ERGO => (Low, [765, 2550, 2295]),
        GLM => (Minimal, [393, 7300, 1236]),
        KIMI => (Effort::None, [788, 9300, 3940]),
        DEEPSEEK => (Effort::None, [98, 200, 290]),
        INKLING => (Minimal, [34, 680, 135]),
        QWEN => (Effort::None, [48, 240, 288]),
        MIMO => (Effort::None, [112, 224, 224]),
        GLM_FLASH => (Minimal, [65, 1300, 217]),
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
