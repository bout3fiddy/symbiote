use super::*;
use symbiote_providers::boundless::{decode, encode};

pub(super) const NOTE: &str = "checked clamp negative paths";
const LATER: &str = "That finding is recorded.";

pub(super) fn scripted(
    request: Request<'_>,
    answer: impl FnOnce(Value) -> Result<Value>,
) -> Result<Response> {
    let payload = encode(request)?;
    assert_eq!(payload["model"], request.profile.id);
    assert_eq!(payload["max_tokens"], request.max_tokens);
    let asks_more = |m: &Value| m["content"].to_string().contains(LATER);
    let messages = payload["messages"].as_array();
    let is_more = messages.is_some_and(|all| all.iter().any(asks_more));
    let response = if is_more {
        let stage = payload["messages"][2]["content"].to_string();
        assert!(!stage.contains("repair_probe\\"), "a mended claim led on");
        super::response(json!({"finding":null}))
    } else {
        answer(payload)?
    };
    decode(request.profile, response)
}
