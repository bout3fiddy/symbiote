use super::*;
use symbiote_providers::boundless::{decode, encode};

pub(super) const NOTE: &str = "checked clamp negative paths";

pub(super) fn scripted(
    request: Request<'_>,
    answer: impl FnOnce(Value) -> Result<Value>,
) -> Result<Response> {
    let payload = encode(request)?;
    assert_eq!(payload["model"], request.profile.id);
    assert_eq!(payload["max_tokens"], request.max_tokens);
    let reply = answer(payload)?;
    let said = reply["choices"][0]["message"]["content"].as_str();
    let said = said.map(serde_json::from_str::<Value>);
    copies::hand_in(&said.and_then(Result::ok).unwrap_or_default());
    let reply = decode(request.profile, reply)?;
    request.kept(&reply).map(|()| reply)
}
