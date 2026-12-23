use super::billing::usage;
use super::tools::tools_schema;
use crate::catalog::{Profile, resolve};
use crate::model::{
    Effort, FINISH_REASON_BYTES_MAX, Finish, Message, REASONING_ECHO_BYTES_MAX, Request, Response,
    TOOL_ARGS_BYTES_MAX, TOOL_CALLS_MAX, TOOL_NAME_BYTES_MAX, ToolCall, Tools, Usage,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const EFFORTS: [(Effort, &str); 7] = [
    (Effort::None, "none"),
    (Effort::Minimal, "minimal"),
    (Effort::Low, "low"),
    (Effort::Medium, "medium"),
    (Effort::High, "high"),
    (Effort::ExtraHigh, "xhigh"),
    (Effort::Max, "max"),
];

pub fn request_allowed(request: &Value) -> bool {
    let Some(profile) = request["model"].as_str().and_then(resolve) else {
        return false;
    };
    let effort_ok = match request.get("reasoning_effort") {
        None | Some(Value::Null) => true,
        Some(value) => EFFORTS
            .iter()
            .any(|&(effort, name)| value == name && profile.allows(effort)),
    };
    let tokens_ok = request.get("max_tokens").is_none_or(|value| {
        value
            .as_u64()
            .is_some_and(|tokens| (1..=u64::from(profile.tokens_max)).contains(&tokens))
    });
    let allowed = effort_ok
        && tokens_ok
        && (profile.tools || request.get("tools").is_none())
        && request.get("background").is_none_or(|v| v == false)
        && request["stream"].as_bool().is_some();
    if allowed {
        assert!(!profile.family.is_empty());
        assert_ne!(request.get("background"), Some(&Value::Bool(true)));
    }
    allowed
}

pub fn encode(request: Request<'_>) -> Result<Value> {
    let profile = request.profile;
    ensure!(
        resolve(profile.id) == Some(profile),
        "unregistered model profile"
    );
    let (_, effort) = EFFORTS
        .iter()
        .find(|(effort, _)| *effort == request.effort)
        .context("invalid model effort")?;
    ensure!(!request.messages.is_empty(), "empty inference request");
    ensure!(
        request
            .messages
            .iter()
            .map(Message::payload_bytes)
            .sum::<usize>()
            <= profile.context_bytes_max,
        "context full"
    );
    let mut payload = json!({
        "model": profile.id,
        "max_tokens": request.max_tokens,
        "reasoning_effort": effort,
        "stream": false,
        "messages": request.messages.iter().map(encode_message).collect::<Vec<_>>(),
    });
    ensure!(
        serde_json::to_vec(&payload["messages"])?.len() <= profile.context_bytes_max,
        "context full"
    );
    if request.tools != Tools::Unavailable {
        payload["tools"] = tools_schema(request.can_test);
        if request.tools == Tools::Disabled {
            payload["tool_choice"] = json!("none");
        }
    }
    ensure!(
        request_allowed(&payload),
        "unpriced or unsupported inference request"
    );
    assert_eq!(payload["model"], profile.id);
    assert_eq!(
        payload["messages"].as_array().map(Vec::len),
        Some(request.messages.len())
    );
    assert_eq!(
        payload["tool_choice"] == "none",
        request.tools == Tools::Disabled
    );
    assert_eq!(
        payload["tools"].is_array(),
        request.tools != Tools::Unavailable
    );
    Ok(payload)
}

pub(super) fn context_bytes(messages: &[Message]) -> Result<usize> {
    let encoded = messages.iter().map(encode_message).collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&encoded)?.len();
    assert_eq!(messages.len(), encoded.len());
    assert!(bytes >= messages.iter().map(Message::payload_bytes).sum::<usize>());
    Ok(bytes)
}

fn encode_message(message: &Message) -> Value {
    match message {
        Message::System(text) => json!({"role":"system","content":text}),
        Message::User(text) => json!({"role":"user","content":text}),
        Message::Assistant(text) => json!({"role":"assistant","content":text}),
        Message::Tool { id, content } => json!({"role":"tool","tool_call_id":id,"content":content}),
        Message::Calls {
            text,
            reasoning,
            calls,
        } => {
            let tools: Vec<_> = calls
                .iter()
                .map(|call| {
                    json!({
                        "type":"function",
                        "id": call.id,
                        "function":{"name":call.name,"arguments":call.arguments},
                    })
                })
                .collect();
            let mut message = json!({
                "role":"assistant",
                "content":(!text.is_empty()).then_some(text),
                "tool_calls":tools,
            });
            if let Some(reasoning) = reasoning {
                message["reasoning_content"] = json!(reasoning);
            }
            assert_eq!(message["content"].is_null(), text.is_empty());
            assert_eq!(
                message.get("reasoning_content").is_some(),
                reasoning.is_some()
            );
            message
        }
    }
}

pub fn decode(profile: Profile, reply: Value) -> Result<Response> {
    let measured = usage(profile, &reply);
    decode_measured(reply, measured)
}

pub(super) fn decode_measured(mut reply: Value, usage: Usage) -> Result<Response> {
    let choice = reply
        .get_mut("choices")
        .and_then(|v| v.get_mut(0))
        .context("missing model output")?;
    let finish = match choice["finish_reason"].as_str() {
        Some("stop") => Finish::Stop,
        Some("length") => Finish::Length,
        Some("tool_calls") => Finish::ToolCalls,
        Some(other)
            if other.len() <= FINISH_REASON_BYTES_MAX
                && other
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_') =>
        {
            Finish::Other(other.to_owned())
        }
        _ => Finish::Missing,
    };
    let message = choice.get_mut("message").context("missing model output")?;
    let reasoning = message["reasoning_content"]
        .as_str()
        .or_else(|| message["reasoning"].as_str())
        .filter(|s| !s.is_empty() && s.len() <= REASONING_ECHO_BYTES_MAX)
        .map(str::to_owned);
    let mut calls = Vec::new();
    if let Some(raw) = message["tool_calls"].as_array() {
        ensure!(raw.len() <= TOOL_CALLS_MAX, "too many tool calls");
        for call in raw {
            calls.push(decode_call(call)?);
        }
        assert_eq!(calls.len(), raw.len());
    }
    let text = match message.get_mut("content").map(Value::take) {
        Some(Value::String(text)) => text,
        _ => String::new(),
    };
    let response = Response {
        text,
        reasoning,
        calls,
        finish,
        usage,
    };
    response.validate()?;
    assert!(response.calls.len() <= TOOL_CALLS_MAX);
    assert!(response.reasoning.as_ref().is_none_or(|s| !s.is_empty()));
    Ok(response)
}

fn decode_call(call: &Value) -> Result<ToolCall> {
    let id = call["id"].as_str().unwrap_or_default();
    let function = &call["function"];
    let name = function["name"].as_str().unwrap_or_default();
    ensure!(id.len() <= TOOL_NAME_BYTES_MAX, "oversized tool id");
    ensure!(name.len() <= TOOL_NAME_BYTES_MAX, "oversized tool name");
    let arguments = match &function["arguments"] {
        Value::String(s) => s.clone(),
        other if other.is_object() => other.to_string(),
        _ => String::new(),
    };
    ensure!(
        arguments.len() <= TOOL_ARGS_BYTES_MAX,
        "oversized tool arguments"
    );
    Ok(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    })
}
