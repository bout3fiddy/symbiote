use crate::catalog::{Profile, TOKENS_MAX};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
pub use symbiote_core::knobs::Effort;
use symbiote_engine::{BudgetStop, Meter, Origin};

pub const REPLY_BYTES_MAX: u64 = 1024 * 1024;
pub const REASONING_ECHO_BYTES_MAX: usize = 512 * 1024;
pub const TOOL_CALLS_MAX: usize = 16;
pub const TOOL_ARGS_BYTES_MAX: usize = 64 * 1024;
pub const TOOL_NAME_BYTES_MAX: usize = 128;
pub const FINISH_REASON_BYTES_MAX: usize = 64;
const _: () = {
    assert!(REASONING_ECHO_BYTES_MAX < REPLY_BYTES_MAX as usize);
    assert!(REASONING_ECHO_BYTES_MAX >= TOKENS_MAX as usize * 4);
    assert!(TOOL_ARGS_BYTES_MAX < REPLY_BYTES_MAX as usize);
    assert!(TOOL_CALLS_MAX * TOOL_NAME_BYTES_MAX < TOOL_ARGS_BYTES_MAX);
};

pub trait ModelProvider {
    fn complete(&mut self, request: Request<'_>) -> Result<Response>;
    fn context_bytes(&self, messages: &[Message]) -> Result<usize> {
        Ok(messages.iter().map(Message::payload_bytes).sum())
    }

    fn take_failure_usage(&mut self) -> Option<Usage> {
        None
    }

    fn need(&self) -> f64 {
        0.0
    }

    fn pause(&mut self, _: u64) -> Result<()> {
        Ok(())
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

pub type Keep<'a> = dyn Fn(&Response) -> Result<()> + 'a;

#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub profile: Profile,
    pub effort: Effort,
    pub max_tokens: u32,
    pub messages: &'a [Message],
    pub can_call: bool,
    pub origin: Option<&'a Origin>,
    pub first_request: Option<u64>,
    pub keep: Option<&'a Keep<'a>>,
}

impl Request<'_> {
    pub fn kept(&self, reply: &Response) -> Result<()> {
        assert!(!self.messages.is_empty());
        assert!(self.max_tokens > 0);
        let keep = self.keep.filter(|_| reply.validate().is_ok());
        keep.map_or(Ok(()), |keep| keep(reply))
    }
}

#[derive(Serialize, Deserialize)]
pub enum Message {
    System(String),
    User(String),
    Assistant(String),
    Calls {
        text: String,
        reasoning: Option<String>,
        calls: Vec<ToolCall>,
    },
    Tool {
        id: String,
        content: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Finish {
    Stop,
    Length,
    ToolCalls,
    Other(String),
    #[default]
    Missing,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Response {
    pub text: String,
    pub reasoning: Option<String>,
    pub calls: Vec<ToolCall>,
    pub finish: Finish,
    pub usage: Usage,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cached_tokens: Option<u32>,
    pub reasoning_tokens: Option<u32>,
    pub reported_usd: Option<f64>,
    pub estimated_nano_usd: Option<u64>,
    pub wait_ms: Option<u64>,
    pub first_ms: Option<u64>,
    pub stalled: bool,
    pub request: Option<u64>,
}

impl Usage {
    pub(crate) fn nano_usd(self) -> Option<u64> {
        assert!(self.reported_usd.is_none_or(|usd| usd >= 0.0));
        let reported = self.reported_usd.map(|usd| (usd * 1e9).round() as u64);
        reported.or(self.estimated_nano_usd)
    }

    pub(crate) fn apply(self, meter: &mut Meter) -> Result<()> {
        assert!(meter.request.is_none());
        assert!(meter.input_tokens.is_none());
        ensure!(
            self.reported_usd
                .is_none_or(|cost| cost.is_finite() && cost >= 0.0),
            "invalid provider charge"
        );
        meter.input_tokens = self.input_tokens;
        meter.output_tokens = self.output_tokens;
        meter.reasoning_tokens = self.reasoning_tokens;
        meter.cached_tokens = self.cached_tokens;
        meter.reported_usd = self.reported_usd;
        meter.estimated_nano_usd = self.estimated_nano_usd;
        meter.wait_ms = self.wait_ms;
        meter.first_ms = self.first_ms;
        meter.stalled = self.stalled;
        meter.request = self.request;
        Ok(())
    }
}

impl Response {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.text.len() as u64 <= REPLY_BYTES_MAX,
            "oversized model reply"
        );
        ensure!(self.calls.len() <= TOOL_CALLS_MAX, "too many tool calls");
        for call in &self.calls {
            ensure!(
                call.name.len() <= TOOL_NAME_BYTES_MAX,
                "oversized tool name"
            );
            ensure!(call.id.len() <= TOOL_NAME_BYTES_MAX, "oversized tool id");
            ensure!(
                call.arguments.len() <= TOOL_ARGS_BYTES_MAX,
                "oversized tool arguments"
            );
        }
        ensure!(
            self.reasoning
                .as_ref()
                .is_none_or(|s| s.len() <= REASONING_ECHO_BYTES_MAX),
            "oversized reasoning"
        );
        Ok(())
    }
}

impl Finish {
    pub(crate) fn label(&self) -> Option<&str> {
        match self {
            Self::Stop => Some("stop"),
            Self::Length => Some("length"),
            Self::ToolCalls => Some("tool_calls"),
            Self::Missing => None,
            Self::Other(label) => Some(label)
                .filter(|text| text.len() <= FINISH_REASON_BYTES_MAX)
                .filter(|text| text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
                .map(String::as_str),
        }
    }
}

impl Message {
    pub(crate) fn payload_bytes(&self) -> usize {
        match self {
            Self::System(text) | Self::User(text) | Self::Assistant(text) => text.len(),
            Self::Tool { id, content } => id.len() + content.len(),
            Self::Calls {
                text,
                reasoning,
                calls,
            } => {
                assert!(!calls.is_empty());
                assert!(calls.len() <= TOOL_CALLS_MAX);
                let bytes = calls
                    .iter()
                    .map(|call| call.id.len() + call.name.len() + call.arguments.len())
                    .sum::<usize>();
                text.len() + reasoning.as_ref().map_or(0, String::len) + bytes
            }
        }
    }
}
