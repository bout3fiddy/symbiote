use super::{
    billing::{listed, usage},
    encode, parse_ratelimit, parse_sse, refusal, request_allowed,
    wire::{context_bytes, decode_measured},
};
use crate::{
    budget::Pace,
    catalog::{PAYLOAD_BYTES_MAX, Profile, resolve},
    model::{Message, ModelProvider, REPLY_BYTES_MAX, Request, Response, Usage},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::io::BufReader;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use symbiote_core::dispatch::{
    ATTEMPTS_MAX, Attempts, Decision, Fault, Flow, PATIENCE_MS, WAIT_SECS_MAX, is_cut,
};
use symbiote_core::pace::{CALL_MS_MAX, Sent};
use symbiote_engine::{BudgetStop, StreamFailure, now_ms};

type HttpReply = ureq::http::Response<ureq::Body>;

const KEY_BYTES_MAX: usize = 4096;
const CONNECT_SECS: u64 = 30;
const ERROR_CODE_BYTES_MAX: usize = 64;
const REFUSAL_BYTES_MAX: u64 = 4096;
const CHAT_URL: &str = "https://api.inference.boundless.network/v1/chat/completions";
const REQUESTS_URL: &str = "https://api.inference.boundless.network/v1/requests";
const TIMEOUT_SECS: u64 = 60 * 60;
const LIST_SECS: u64 = 3;
const LIST_BYTES_MAX: u64 = 128 * 1024;
const LISTED_AFTER_MS: u64 = 500;
const LISTED_WITHIN_SECS: u64 = 10;
const REQUEST_BYTES_MAX: usize = 2 * 1024 * 1024;
const _: () = {
    assert!(CONNECT_SECS * 1000 < PATIENCE_MS);
    assert!(PATIENCE_MS + REQUEST_BYTES_MAX as u64 / 10 < TIMEOUT_SECS * 1000);
    assert!(TIMEOUT_SECS * 1000 <= CALL_MS_MAX);
    assert!(LIST_SECS < CONNECT_SECS);
    assert!(LISTED_AFTER_MS < LIST_SECS * 1000);
    assert!(WAIT_SECS_MAX < TIMEOUT_SECS);
    assert!(ERROR_CODE_BYTES_MAX as u64 <= REFUSAL_BYTES_MAX);
    assert!(REFUSAL_BYTES_MAX <= LIST_BYTES_MAX);
    assert!(PAYLOAD_BYTES_MAX < REQUEST_BYTES_MAX);
    assert!(LIST_BYTES_MAX <= REPLY_BYTES_MAX);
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

struct Call {
    profile: Profile,
    is_followup: bool,
    sent_bytes: usize,
    received_bytes: usize,
    wait_ms: u64,
    started: Instant,
    flow: Flow,
}

impl Call {
    fn new(profile: Profile, payload: &Value, asked: Instant) -> Self {
        let sent_bytes = payload.to_string().len();
        assert!(sent_bytes <= REQUEST_BYTES_MAX);
        let started = Instant::now();
        assert!(started >= asked);
        let flow = Flow::new(sent_bytes);
        assert!(flow.first_ms.is_none());
        assert!(flow.until_ms < TIMEOUT_SECS * 1000);
        let mut messages = payload["messages"].as_array().into_iter().flatten();
        Self {
            profile,
            is_followup: messages.any(|message| message["role"] == "assistant"),
            sent_bytes,
            received_bytes: 0,
            wait_ms: started.duration_since(asked).as_millis() as u64,
            started,
            flow,
        }
    }

    fn stalled(&mut self) -> bool {
        assert!(self.sent_bytes > 0);
        let now_ms = self.started.elapsed().as_millis() as u64;
        self.flow.stalled(self.received_bytes, now_ms)
    }

    fn timed(&self, usage: Usage) -> Usage {
        assert!(usage.wait_ms.is_none());
        assert_eq!(self.flow.first_ms.is_some(), self.received_bytes > 0);
        let spent_ms = self.started.elapsed().as_millis() as u64;
        assert!(self.flow.first_ms <= Some(spent_ms));
        Usage {
            wait_ms: Some(self.wait_ms),
            first_ms: self.flow.first_ms,
            ..usage
        }
    }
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

    fn reserve(&self, model: &str) -> Result<Sent> {
        let _ = self.settle_open();
        let mut waited_secs = 0;
        while !self.cancelled() {
            let secs = match self.pace.send(model)? {
                Ok(sent) => return Ok(sent),
                Err(wait_ms) => wait_ms.div_ceil(1000),
            };
            assert!(secs > 0);
            waited_secs += secs;
            assert!(waited_secs >= secs);
            if waited_secs > WAIT_SECS_MAX {
                return Err(BudgetStop("inference limit").into());
            }
            self.sleep_secs(secs)?;
        }
        Err(BudgetStop("cancelled").into())
    }

    fn refused(
        &mut self,
        sent: &Sent,
        response: &mut ureq::http::Response<ureq::Body>,
    ) -> Result<u64> {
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
        let kind = refusal(seconds, limited, &message);
        self.pace.settle(sent, None)?;
        self.pace.change(|account, _, now| {
            account.observe_limits(hints, now);
            account.refused(kind, wait, now);
            assert_eq!(account.last_refusal, Some(kind));
            assert!(account.retry_ms >= now);
            Ok(())
        })?;
        Ok(wait)
    }

    fn post(&self, payload: &Value, call: &Call) -> Result<HttpReply> {
        assert_eq!(payload["model"], call.profile.id);
        assert_eq!(payload["stream"], true);
        assert_eq!(payload["stream_options"]["include_usage"], true);
        let patience = Some(Duration::from_millis(call.flow.until_ms));
        self.agent
            .post(CHAT_URL)
            .config()
            .timeout_recv_response(patience)
            .timeout_per_read(patience)
            .build()
            .header("Authorization", format!("Bearer {}", self.key))
            .send_json(payload)
            .map_err(|_| anyhow::anyhow!("Boundless transport error"))
    }

    fn send(&mut self, request: Request<'_>) -> Result<Response> {
        let mut payload = encode(request)?;
        prepare_stream(&mut payload)?;
        let mut attempts = Attempts::default();
        let asked = Instant::now();
        for _ in 0..ATTEMPTS_MAX {
            self.failure_usage = None;
            let sent = self.reserve(request.profile.id)?;
            let mut call = Call::new(request.profile, &payload, asked);
            let (fault, error) = match self.post(&payload, &call) {
                Err(error) => self.unfinished(sent, call, error)?,
                Ok(response) if response.status().is_success() => {
                    self.observe_limits(&response)?;
                    match self.read_reply(response, &mut call) {
                        Ok(reply) => return self.finished(sent, call, reply),
                        Err(error) => self.unfinished(sent, call, error)?,
                    }
                }
                Ok(response) => self.reject(sent, response, call)?,
            };
            match attempts.decide(fault) {
                Decision::Stop => return Err(error),
                Decision::RemoveHistory => {
                    assert_eq!(fault, Fault::UnsupportedHistory);
                    if !strip_reasoning_history(&mut payload) {
                        return Err(error);
                    }
                }
                Decision::RetryAfter(seconds) => {
                    assert_ne!(fault, Fault::Rejected);
                    let is_limit = matches!(fault, Fault::RateLimited(_));
                    assert_eq!(error.is::<BudgetStop>(), is_limit);
                    self.sleep_secs(seconds)?;
                }
            }
        }
        unreachable!("dispatch retry limit and attempt count diverged")
    }

    fn finished(&mut self, sent: Sent, call: Call, reply: Value) -> Result<Response> {
        assert!(call.received_bytes > 0 || call.flow.first_ms.is_none());
        let usage = call.timed(usage(call.profile, &reply));
        match usage.usd() {
            Some(usd) => self.pace.settle(&sent, Some(usd))?,
            None => drop(self.pace.ended(sent)?),
        }
        assert!(self.failure_usage.is_none());
        decode_measured(reply, usage).inspect_err(|_| self.failure_usage = Some(usage))
    }

    fn reject(
        &mut self,
        sent: Sent,
        mut response: HttpReply,
        call: Call,
    ) -> Result<(Fault, anyhow::Error)> {
        let code = response.status().as_u16();
        assert!(!response.status().is_success());
        if code == 429 {
            let seconds = self.refused(&sent, &mut response)?;
            assert!(seconds > 0);
            return Ok((Fault::RateLimited(seconds), BudgetStop("HTTP 429").into()));
        }
        if !matches!(code, 400..=405 | 413 | 415 | 422) {
            assert_eq!(call.received_bytes, 0);
            let error = anyhow::anyhow!("Boundless HTTP {code}");
            return self.unfinished(sent, call, error);
        }
        assert!(response.status().is_client_error());
        self.pace.settle(&sent, None)?;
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

    fn settle_open(&self) -> Result<()> {
        let now = now_ms()?;
        for sent in self.pace.open()?.iter().filter(|sent| sent.is_over(now)) {
            assert!(sent.at_ms < now);
            assert!(sent.ended_ms.is_none_or(|end| end < now));
            self.pace.reconcile(sent, |sent| self.listed(sent))?;
        }
        Ok(())
    }

    fn listed(&self, sent: &Sent) -> Result<Option<Usage>> {
        let profile = resolve(&sent.model).context("unknown model")?;
        let from = (sent.at_ms / 1000).saturating_sub(1);
        let to = from + 1 + LISTED_WITHIN_SECS;
        assert!((from..to).contains(&(sent.at_ms / 1000)));
        assert!(!sent.model.contains(['&', '?', '#', ' ']));
        let url = format!(
            "{REQUESTS_URL}?model={}&start={from}&end={to}&limit=100",
            sent.model
        );
        let mut response = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(Duration::from_secs(LIST_SECS)))
            .build()
            .header("Authorization", format!("Bearer {}", self.key))
            .call()?;
        ensure!(response.status().is_success(), "no request list");
        let body = response.body_mut().with_config().limit(LIST_BYTES_MAX);
        listed(profile, &body.read_json()?, sent)
    }

    fn observe_limits(&self, response: &HttpReply) -> Result<()> {
        assert!(response.status().is_success());
        let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
        let hints = parse_ratelimit(header("ratelimit-policy"), header("ratelimit"));
        if hints.concurrency_cap.is_some() || hints.min_remaining.is_some() {
            self.pace.change(|account, _, now| {
                account.observe_limits(hints, now);
                Ok(())
            })?;
        }
        Ok(())
    }

    fn read_reply(&self, mut response: HttpReply, call: &mut Call) -> Result<Value> {
        assert!(response.status().is_success());
        let is_sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("event-stream"));
        if is_sse {
            let moot = || self.moot.iter().any(|flag| flag.load(Ordering::Relaxed));
            let reader = BufReader::new(response.into_body().into_reader());
            parse_sse(reader, |bytes| {
                call.received_bytes = bytes;
                call.stalled() || is_cut((self.stop)(), moot(), call.is_followup)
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

    fn unfinished(
        &mut self,
        sent: Sent,
        mut call: Call,
        error: anyhow::Error,
    ) -> Result<(Fault, anyhow::Error)> {
        let is_cancelled = self.cancelled();
        let stalled = call.stalled() && !is_cancelled;
        let sent = self.pace.ended(sent)?;
        std::thread::sleep(Duration::from_millis(LISTED_AFTER_MS));
        let listed = self.pace.reconcile(&sent, |sent| self.listed(sent));
        let usage = listed.unwrap_or_default().unwrap_or_default();
        assert!(!usage.stalled);
        self.failure_usage = Some(Usage {
            stalled,
            ..call.timed(usage)
        });
        let error = if stalled {
            anyhow::anyhow!("Boundless stream stalled").context(StreamFailure)
        } else {
            error
        };
        let is_over = stalled || is_cancelled;
        assert_eq!(error.is::<StreamFailure>() && is_over, stalled);
        let fault = [Fault::Lost, Fault::Rejected][usize::from(is_over)];
        Ok((fault, error))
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
    assert_eq!(payload["stream"], true);
    Ok(())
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
