use super::{
    billing::{abandoned, usage},
    encode, parse_ratelimit, parse_sse, refusal, request_allowed,
    wire::{context_bytes, decode_measured},
};
use crate::{
    budget::Pace,
    catalog::PAYLOAD_BYTES_MAX,
    model::{Message, ModelProvider, REPLY_BYTES_MAX, Request, Response, Usage},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::io::BufReader;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use symbiote_core::dispatch::{
    ATTEMPTS_MAX, Attempts, CONCURRENCY_RETRIES_MAX, Decision, Fault, WAIT_SECS_MAX,
};
use symbiote_core::pace::{Account, Refusal};
use symbiote_engine::BudgetStop;

type HttpReply = ureq::http::Response<ureq::Body>;

const KEY_BYTES_MAX: usize = 4096;
const CONNECT_SECS: u64 = 30;
const IDENTIFIER_BYTES_MAX: usize = 128;
const ERROR_CODE_BYTES_MAX: usize = 64;
const RECONCILE_COST_USD_MAX: f64 = 1e6;
const REFUSAL_BYTES_MAX: u64 = 4096;
const CHAT_URL: &str = "https://api.inference.boundless.network/v1/chat/completions";
const REQUESTS_URL: &str = "https://api.inference.boundless.network/v1/requests";
const TIMEOUT_SECS: u64 = 20 * 60;
const STREAM_IDLE_SECS: u64 = 180;
const RECONCILE_TIMEOUT_SECS: u64 = 10;
const RECONCILE_BYTES_MAX: u64 = 16 * 1024;
const REQUEST_BYTES_MAX: usize = 2 * 1024 * 1024;
const _: () = {
    assert!(CONNECT_SECS < STREAM_IDLE_SECS);
    assert!(STREAM_IDLE_SECS < TIMEOUT_SECS);
    assert!(RECONCILE_TIMEOUT_SECS < CONNECT_SECS);
    assert!(ATTEMPTS_MAX > CONCURRENCY_RETRIES_MAX);
    assert!(ERROR_CODE_BYTES_MAX as u64 <= REFUSAL_BYTES_MAX);
    assert!((IDENTIFIER_BYTES_MAX as u64) < RECONCILE_BYTES_MAX);
    assert!(REFUSAL_BYTES_MAX <= RECONCILE_BYTES_MAX);
    assert!(PAYLOAD_BYTES_MAX < REQUEST_BYTES_MAX);
    assert!(RECONCILE_BYTES_MAX <= REPLY_BYTES_MAX);
};

#[derive(Clone)]
pub(crate) struct Boundless<'a> {
    pace: &'a Pace,
    agent: ureq::Agent,
    key: String,
    stop: fn() -> bool,
    moot: Vec<Arc<AtomicBool>>,
    failure_usage: Option<Usage>,
}

pub(super) fn key() -> Result<String> {
    let key =
        std::env::var("BOUNDLESS_API_KEY").context("export BOUNDLESS_API_KEY before attaching")?;
    ensure!(
        (1..=KEY_BYTES_MAX).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()),
        "invalid BOUNDLESS_API_KEY"
    );
    Ok(key)
}

pub(crate) fn check_key() -> Result<()> {
    key().map(drop)
}

impl<'a> Boundless<'a> {
    pub fn from_env(pace: &'a Pace, stop: fn() -> bool) -> Result<Self> {
        assert!(CHAT_URL.starts_with("https://api.inference.boundless.network/"));
        assert!(REQUESTS_URL.starts_with("https://api.inference.boundless.network/"));
        assert_ne!(CHAT_URL, REQUESTS_URL);
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(CONNECT_SECS)))
            .timeout_recv_response(Some(Duration::from_secs(STREAM_IDLE_SECS)))
            .timeout_per_read(Some(Duration::from_secs(STREAM_IDLE_SECS)))
            .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Ok(Self {
            pace,
            agent: ureq::Agent::new_with_config(config),
            key: key()?,
            stop,
            moot: Vec::new(),
            failure_usage: None,
        })
    }

    fn cancelled(&self) -> bool {
        (self.stop)() || self.moot.iter().any(|flag| flag.load(Ordering::Relaxed))
    }

    fn sleep_secs(&self, secs: u64) -> Result<()> {
        assert!(secs > 0);
        assert!(secs <= WAIT_SECS_MAX);
        for _ in 0..secs {
            if self.cancelled() {
                return Err(BudgetStop("cancelled").into());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    fn reserve(&mut self) -> Result<Account> {
        for _ in 0..=CONCURRENCY_RETRIES_MAX {
            if self.cancelled() {
                return Err(BudgetStop("cancelled").into());
            }
            let outcome = self.pace.change(|account, now| {
                let wait = account.call_wait_ms(now);
                if wait > 0 {
                    return Ok(Err(wait));
                }
                assert!(now >= account.retry_ms);
                let before = *account;
                account.debit(None, now);
                assert!(account.today.unconfirmed_calls > before.today.unconfirmed_calls);
                assert!(account.jar.left_usd <= before.jar.left_usd);
                assert_eq!(account.today.metered_calls, before.today.metered_calls);
                assert_eq!(account.today.estimated_usd, before.today.estimated_usd);
                Ok(Ok(before))
            })?;
            match outcome {
                Ok(before) => return Ok(before),
                Err(wait_ms) => {
                    let secs = wait_ms.div_ceil(1000);
                    if secs > WAIT_SECS_MAX {
                        return Err(BudgetStop("inference limit").into());
                    }
                    assert!(secs * 1000 >= wait_ms);
                    assert!(secs * 1000 - wait_ms < 1000);
                    self.sleep_secs(secs.max(1))?;
                }
            }
        }
        Err(BudgetStop("inference limit").into())
    }

    fn refused(
        &mut self,
        before: Account,
        response: &mut ureq::http::Response<ureq::Body>,
    ) -> Result<(Refusal, u64)> {
        let seconds = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or_default();
        let policy_hdr = response
            .headers()
            .get("ratelimit-policy")
            .and_then(|v| v.to_str().ok());
        let limit_hdr = response
            .headers()
            .get("ratelimit")
            .and_then(|v| v.to_str().ok());
        let hints = parse_ratelimit(policy_hdr, limit_hdr);
        let limited = hints.window_exhausted || limit_hdr.is_some_and(|s| !s.trim().is_empty());
        let message = rejection_message(response);
        let wait = seconds.max(hints.reset_secs.unwrap_or_default()).max(1);
        assert!(wait >= seconds);
        assert!(wait >= hints.reset_secs.unwrap_or_default());
        let kind = refusal(seconds, limited, &message, before.jar.left_usd);
        self.pace.change(|account, now| {
            account.release(&before, now);
            account.observe_limits(hints, now);
            account.refused(kind, wait, now);
            assert_eq!(account.last_refusal, Some(kind));
            assert!(account.retry_ms >= now);
            Ok(())
        })?;
        Ok((kind, wait))
    }

    fn send(&mut self, request: Request<'_>) -> Result<Response> {
        self.failure_usage = None;
        let mut payload = encode(request)?;
        prepare_stream(&mut payload)?;
        let model = request.profile.id;
        let mut attempts = Attempts::default();
        for _ in 0..ATTEMPTS_MAX {
            assert_eq!(payload["model"], model);
            assert_eq!(payload["stream"], true);
            assert_eq!(payload["stream_options"]["include_usage"], true);
            let before = self.reserve()?;
            let response = self
                .agent
                .post(CHAT_URL)
                .header("Authorization", format!("Bearer {}", self.key))
                .send_json(&payload);
            let (fault, error) = match response {
                Err(_) => (Fault::Unknown, anyhow::anyhow!("Boundless transport error")),
                Ok(response) if response.status().is_success() => {
                    let identifier = inference_id(&response);
                    self.observe_limits(&response)
                        .map_err(|_| BudgetStop::unknown())?;
                    let mut received = 0;
                    match self.read_reply(response, &mut received) {
                        Ok(reply) => {
                            let measured = usage(request.profile, &reply);
                            let settled = self
                                .settle_usage(measured, before, identifier)
                                .map_err(|_| BudgetStop::unknown())?;
                            return decode_measured(reply, settled)
                                .inspect_err(|_| self.failure_usage = Some(settled));
                        }
                        Err(error) => {
                            let sent = payload.to_string().len();
                            let partial = abandoned(request.profile, sent, received);
                            (self.unfinished(before, identifier, partial)?, error)
                        }
                    }
                }
                Ok(response) => self
                    .reject(before, response)
                    .map_err(|_| BudgetStop::unknown())?,
            };
            match attempts.decide(fault) {
                Decision::Hold => {
                    assert_eq!(fault, Fault::Unknown);
                    return Err(BudgetStop::unconfirmed(error));
                }
                Decision::Stop => return Err(error),
                Decision::RemoveHistory => {
                    assert_eq!(fault, Fault::UnsupportedHistory);
                    if !strip_reasoning_history(&mut payload) {
                        return Err(error);
                    }
                }
                Decision::RetryAfter(seconds) => {
                    assert_ne!(fault, Fault::Unknown);
                    assert_ne!(fault, Fault::Rejected);
                    if error.is::<BudgetStop>() && !matches!(fault, Fault::RateLimited(..)) {
                        return Err(error);
                    }
                    self.sleep_secs(seconds)?;
                }
            }
        }
        unreachable!("dispatch retry limit and attempt count diverged")
    }

    fn reject(
        &mut self,
        before: Account,
        mut response: HttpReply,
    ) -> Result<(Fault, anyhow::Error)> {
        let code = response.status().as_u16();
        assert!(!response.status().is_success());
        if code == 429 {
            let (kind, seconds) = self.refused(before, &mut response)?;
            assert!(seconds > 0);
            return Ok((
                Fault::RateLimited(kind, seconds),
                BudgetStop("HTTP 429").into(),
            ));
        }
        if !matches!(code, 400..=405 | 413 | 415 | 422) {
            let fault = self.reconcile(before, inference_id(&response))?;
            return Ok((fault, anyhow::anyhow!("Boundless HTTP {code}")));
        }
        assert!(response.status().is_client_error());
        self.settle(before, None)?;
        if code == 402 {
            return Ok((
                Fault::Rejected,
                BudgetStop("HTTP 402 budget exceeded").into(),
            ));
        }
        let body = rejection_message(&mut response);
        if code == 404 && body.to_ascii_lowercase().contains("capacity") {
            return Ok((Fault::Capacity, anyhow::anyhow!("model_at_capacity")));
        }
        let fault = if code == 400 {
            Fault::UnsupportedHistory
        } else {
            Fault::Rejected
        };
        let details = error_code(&body)
            .map(|name| format!(" ({name})"))
            .unwrap_or_default();
        Ok((fault, anyhow::anyhow!("Boundless HTTP {code}{details}")))
    }

    fn reconcile(&mut self, before: Account, identifier: Option<String>) -> Result<Fault> {
        let Some(identifier) = identifier else {
            return Ok(Fault::Unknown);
        };
        let Some(info) = self.lookup(&identifier) else {
            return Ok(Fault::Unknown);
        };
        if info.get("inference_id").is_some_and(|id| id != &identifier)
            || !matches!(
                info["status"].as_str(),
                Some("completed" | "succeeded" | "throttled" | "failed")
            )
        {
            return Ok(Fault::Unknown);
        }
        let charge = info["cost"].as_f64().or_else(|| info["cost_usd"].as_f64());
        if let Some(cost) = charge.filter(|cost| (0.0..=RECONCILE_COST_USD_MAX).contains(cost)) {
            assert!(self.failure_usage.is_none());
            self.failure_usage = Some(Usage {
                reported_usd: Some(cost),
                ..Default::default()
            });
            self.settle(before, Some(cost))?;
            return Ok(Fault::Rejected);
        }
        if info["status"] == "throttled" && info["cost"].is_null() && info["cost_usd"].is_null() {
            self.settle(before, None)?;
            return Ok(Fault::Uncharged);
        }
        Ok(Fault::Unknown)
    }

    fn lookup(&self, identifier: &str) -> Option<Value> {
        assert!(!identifier.is_empty());
        assert!(identifier.len() <= IDENTIFIER_BYTES_MAX);
        assert!(
            identifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        );
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(RECONCILE_TIMEOUT_SECS)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        let mut response = ureq::Agent::new_with_config(config)
            .get(format!("{REQUESTS_URL}/{identifier}"))
            .header("Authorization", format!("Bearer {}", self.key))
            .call()
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        response
            .body_mut()
            .with_config()
            .limit(RECONCILE_BYTES_MAX)
            .read_json()
            .ok()
    }

    fn observe_limits(&self, response: &HttpReply) -> Result<()> {
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
        let hints = parse_ratelimit(header("ratelimit-policy"), header("ratelimit"));
        if hints.concurrency_cap.is_some() || hints.min_remaining.is_some() {
            self.pace.change(|account, now| {
                account.observe_limits(hints, now);
                Ok(())
            })?;
        }
        Ok(())
    }

    fn read_reply(&self, mut response: HttpReply, received: &mut u32) -> Result<Value> {
        assert!(response.status().is_success());
        let is_sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("event-stream"));
        if is_sse {
            let reader = BufReader::new(response.into_body().into_reader());
            parse_sse(reader, |chunks| {
                *received = chunks;
                self.cancelled()
            })
        } else {
            response
                .body_mut()
                .with_config()
                .limit(REPLY_BYTES_MAX)
                .read_json()
                .map_err(|_| anyhow::anyhow!("invalid or oversized Boundless response"))
        }
    }

    fn settle_usage(
        &mut self,
        mut measured: Usage,
        before: Account,
        identifier: Option<String>,
    ) -> Result<Usage> {
        let estimate = measured.estimated_nano_usd.map(|nano| nano as f64 / 1e9);
        assert_eq!(estimate.is_some(), measured.estimated_nano_usd.is_some());
        if let Some(cost) = measured.reported_usd.or(estimate) {
            self.settle(before, Some(cost))?;
            return Ok(measured);
        }
        if self.reconcile(before, identifier)? == Fault::Unknown {
            return Err(BudgetStop::unknown());
        }
        assert!(measured.reported_usd.is_none());
        assert!(measured.estimated_nano_usd.is_none());
        if let Some(reconciled) = self.failure_usage.take() {
            assert!(reconciled.reported_usd.is_some());
            measured.reported_usd = reconciled.reported_usd;
        }
        Ok(measured)
    }

    fn unfinished(
        &mut self,
        before: Account,
        identifier: Option<String>,
        partial: Option<Usage>,
    ) -> Result<Fault> {
        let known = self.reconcile(before, identifier);
        let fault = known.unwrap_or(Fault::Unknown);
        if fault != Fault::Unknown || !self.cancelled() {
            return Ok(fault);
        }
        assert!(self.failure_usage.is_none());
        let spent = partial.and_then(|usage| usage.estimated_nano_usd);
        let nano = spent.context("unpriced partial reply")?;
        self.failure_usage = partial;
        self.settle(before, Some(nano as f64 / 1e9))?;
        Ok(Fault::Rejected)
    }

    fn settle(&self, before: Account, charge: Option<f64>) -> Result<()> {
        self.pace.change(|account, now| {
            let unconfirmed = account.today.unconfirmed_calls;
            let metered = account.today.metered_calls;
            account.release(&before, now);
            assert!(account.today.unconfirmed_calls <= unconfirmed);
            assert_eq!(account.today.metered_calls, metered);
            if let Some(cost) = charge {
                assert!(cost.is_finite());
                assert!(cost >= 0.0);
                account.debit(Some(cost), now);
                assert_eq!(account.today.metered_calls, metered.saturating_add(1));
            }
            Ok(())
        })
    }
}

fn prepare_stream(payload: &mut Value) -> Result<()> {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("stream".into(), Value::Bool(true));
        obj.insert("stream_options".into(), json!({"include_usage": true}));
    }
    ensure!(
        request_allowed(payload),
        "unpriced or unsupported inference request"
    );
    ensure!(
        serde_json::to_vec(payload)?.len() <= REQUEST_BYTES_MAX,
        "inference request too large"
    );
    Ok(())
}

fn inference_id(response: &HttpReply) -> Option<String> {
    let value = response.headers().get("inference-id")?.to_str().ok()?;
    if value.is_empty()
        || value.len() > IDENTIFIER_BYTES_MAX
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(value.to_owned())
}

fn rejection_message(response: &mut HttpReply) -> String {
    assert!(response.status().is_client_error());
    response
        .body_mut()
        .with_config()
        .limit(REFUSAL_BYTES_MAX)
        .read_to_vec()
        .ok()
        .filter(|bytes| bytes.len() as u64 <= REFUSAL_BYTES_MAX)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

fn error_code(body: &str) -> Option<String> {
    let value = serde_json::from_str::<Value>(body).ok()?;
    value["error"]["code"]
        .as_str()
        .or_else(|| value["error"]["type"].as_str())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= ERROR_CODE_BYTES_MAX
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .map(str::to_owned)
}

fn strip_reasoning_history(payload: &mut Value) -> bool {
    let mut changed = false;
    if let Some(messages) = payload.get_mut("messages").and_then(Value::as_array_mut) {
        let count = messages.len();
        for msg in messages.iter_mut() {
            if let Some(obj) = msg.as_object_mut()
                && obj.remove("reasoning_content").is_some()
            {
                changed = true;
            }
        }
        assert_eq!(messages.len(), count);
        assert!(
            messages
                .iter()
                .all(|msg| msg.get("reasoning_content").is_none())
        );
    }
    changed
}

impl ModelProvider for Boundless<'_> {
    fn complete(&mut self, request: Request<'_>) -> Result<Response> {
        self.send(request)
    }

    fn context_bytes(&self, messages: &[Message]) -> Result<usize> {
        context_bytes(messages)
    }

    fn take_failure_usage(&mut self) -> Option<Usage> {
        self.failure_usage.take()
    }

    fn cancel_on(&mut self, moot: Arc<AtomicBool>) {
        self.moot.push(moot);
    }

    fn run_parallel<T: Send>(
        &mut self,
        first: impl FnOnce(&mut Self) -> Result<T> + Send,
        second: impl FnOnce(&mut Self) -> Result<T> + Send,
    ) -> (Result<T>, Option<Result<T>>) {
        let mut left = self.clone();
        let mut right = self.clone();
        std::thread::scope(|scope| {
            let h1 = scope.spawn(move || first(&mut left));
            let h2 = scope.spawn(move || second(&mut right));
            let r1 = h1
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("panel worker stopped")));
            let r2 = h2
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("panel worker stopped")));
            (r1, Some(r2))
        })
    }
}
