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
    decode(request.profile, answer(payload)?)
}
