use crate::model::{
    REASONING_ECHO_BYTES_MAX, REPLY_BYTES_MAX, TOOL_ARGS_BYTES_MAX, TOOL_CALLS_MAX,
    TOOL_NAME_BYTES_MAX,
};
use anyhow::{Result, anyhow, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Read};
use symbiote_engine::{BudgetStop, StreamFailure};

const SSE_BYTES_MAX: usize = 16 * 1024 * 1024;
const SSE_LINE_MAX: usize = 256 * 1024;
const REASONING_BYTES_MAX: usize = 256 * 1024;

const _: () = {
    assert!(SSE_LINE_MAX < SSE_BYTES_MAX);
    assert!(REASONING_ECHO_BYTES_MAX <= REASONING_BYTES_MAX);
    assert!(TOOL_ARGS_BYTES_MAX <= SSE_LINE_MAX);
};

#[derive(Default)]
struct Response {
    content: String,
    reasoning_content: String,
    reasoning_bytes: usize,
    tool_calls: BTreeMap<usize, (String, String, String)>,
    tool_args_bytes: usize,
    finish_reason: Option<String>,
    usage_val: Value,
}

pub fn parse_sse(mut reader: impl BufRead, mut stop: impl FnMut(u32) -> bool) -> Result<Value> {
    let mut response = Response::default();
    let mut saw_done = false;
    let mut total_bytes = 0usize;
    let mut chunks = 0u32;
    let mut line = String::new();
    loop {
        if stop(chunks) {
            return Err(BudgetStop("cancelled").into());
        }
        line.clear();

        let left = SSE_BYTES_MAX - total_bytes;
        let limit = left.min(SSE_LINE_MAX) + 1;
        let n = Read::by_ref(&mut reader)
            .take(limit as u64)
            .read_line(&mut line)?;
        assert!(n <= limit);
        if n == 0 {
            break;
        }
        total_bytes += n;
        ensure!(
            n <= SSE_LINE_MAX && total_bytes <= SSE_BYTES_MAX,
            "oversized SSE response"
        );
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = rest.trim();
        if data == "[DONE]" {
            saw_done = true;
            break;
        }
        chunks += 1;
        let chunk: Value =
            serde_json::from_str(data).map_err(|_| anyhow::anyhow!("malformed SSE chunk"))?;
        if chunk.get("error").is_some_and(|e| !e.is_null()) {
            return Err(anyhow!("Boundless stream error").context(StreamFailure));
        }
        if let Some(u) = chunk.get("usage").filter(|v| v.is_object()) {
            response.usage_val = u.clone();
        }
        if let Some(choice) = chunk["choices"].as_array().and_then(|a| a.first())
            && response.append(choice)?
        {
            break;
        }
    }
    if !saw_done && response.finish_reason.is_none() {
        return Err(anyhow!("incomplete Boundless stream").context(StreamFailure));
    }
    assert!(total_bytes <= SSE_BYTES_MAX);
    Ok(response.build())
}

impl Response {
    fn append(&mut self, choice: &Value) -> Result<bool> {
        if let Some(delta) = choice["delta"]["content"].as_str() {
            ensure!(
                (self.content.len() + delta.len()) as u64 <= REPLY_BYTES_MAX,
                "oversized Boundless content"
            );
            self.content.push_str(delta);
        }
        if let Some(reasoning) = choice["delta"]["reasoning_content"]
            .as_str()
            .or_else(|| choice["delta"]["reasoning"].as_str())
        {
            self.reasoning_bytes = self.reasoning_bytes.saturating_add(reasoning.len());
            if self.reasoning_bytes <= REASONING_ECHO_BYTES_MAX {
                self.reasoning_content.push_str(reasoning);
            } else if !self.reasoning_content.is_empty() {
                self.reasoning_content.clear();
            }
            if self.content.is_empty()
                && self.tool_calls.is_empty()
                && self.reasoning_bytes > REASONING_BYTES_MAX
            {
                self.finish_reason = Some("length".into());
                return Ok(true);
            }
        }
        if let Some(fragments) = choice["delta"]["tool_calls"].as_array() {
            self.fragments(fragments)?;
        }
        if let Some(reason) = choice["finish_reason"].as_str()
            && !reason.is_empty()
        {
            self.finish_reason = Some(reason.to_owned());
        }

        assert!(self.reasoning_content.len() <= REASONING_ECHO_BYTES_MAX);
        assert!(self.reasoning_bytes >= self.reasoning_content.len());
        Ok(false)
    }

    fn fragments(&mut self, fragments: &[Value]) -> Result<()> {
        for (frag_pos, frag) in fragments.iter().enumerate() {
            let index = frag
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(frag_pos);
            ensure!(index < TOOL_CALLS_MAX, "too many tool calls");
            let entry = self.tool_calls.entry(index).or_default();
            if let Some(id) = frag.get("id").and_then(Value::as_str)
                && !id.is_empty()
            {
                ensure!(id.len() <= TOOL_NAME_BYTES_MAX, "oversized tool call id");
                entry.0 = id.to_owned();
            }
            if let Some(func) = frag.get("function") {
                if let Some(name) = func.get("name").and_then(Value::as_str)
                    && !name.is_empty()
                    && entry.1 != name
                {
                    ensure!(
                        entry.1.len() + name.len() <= TOOL_NAME_BYTES_MAX,
                        "oversized tool name"
                    );
                    entry.1.push_str(name);
                }
                if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                    self.tool_args_bytes = self.tool_args_bytes.saturating_add(args.len());
                    ensure!(
                        self.tool_args_bytes <= TOOL_ARGS_BYTES_MAX,
                        "oversized tool arguments"
                    );
                    entry.2.push_str(args);
                }
            }
        }

        assert!(self.tool_calls.len() <= TOOL_CALLS_MAX);
        assert_eq!(
            self.tool_args_bytes,
            self.tool_calls
                .values()
                .map(|call| call.2.len())
                .sum::<usize>()
        );
        Ok(())
    }

    fn build(self) -> Value {
        let Self {
            content,
            reasoning_content,
            tool_calls,
            finish_reason,
            usage_val,
            ..
        } = self;
        assert!(content.len() as u64 <= REPLY_BYTES_MAX);
        assert!(usage_val.is_null() || usage_val.is_object());
        let mut message = json!({"content": content});
        if !reasoning_content.is_empty() {
            message["reasoning_content"] = Value::String(reasoning_content);
        }
        if !tool_calls.is_empty() {
            let calls: Vec<Value> = tool_calls
                .into_iter()
                .enumerate()
                .map(|(pos, (_, (id, name, arguments)))| {
                    let call_id = if id.is_empty() {
                        format!("call_{pos}")
                    } else {
                        id
                    };
                    json!({
                        "id": call_id,
                        "type": "function",
                        "function": {"name": name, "arguments": arguments}
                    })
                })
                .collect();
            message["tool_calls"] = Value::Array(calls);
        }
        let mut out = json!({
            "choices": [{
                "finish_reason": finish_reason.unwrap_or_else(|| "stop".into()),
                "message": message
            }]
        });
        if !usage_val.is_null() {
            out["usage"] = usage_val;
        }
        out
    }
}
