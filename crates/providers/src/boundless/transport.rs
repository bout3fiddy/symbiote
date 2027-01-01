use super::{
    billing::{listed, usage},
    encode, parse_ratelimit, parse_sse, refusal,
    wire::{context_bytes, decode_measured},
};
use crate::{
    budget::{self, Pace},
    catalog::{PAYLOAD_BYTES_MAX, Profile, REQUEST_BYTES_MAX, resolve},
    model::{Message, ModelProvider, REPLY_BYTES_MAX, Request, Response, Usage},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufReader, Write};
use std::time::{Duration, Instant};
use symbiote_core::dispatch::{Fault, Flow, PATIENCE_MS, WAIT_SECS_MAX};
use symbiote_core::pace::Refusal;
use symbiote_core::request::{CALL_MS_MAX, Charge, GROUP_MS, LISTED_MS, Listed, SURE_MS, Sent};
use symbiote_engine::{BudgetStop, Origin, StreamFailure, storage_home};

type HttpReply = ureq::http::Response<ureq::Body>;
pub type Keys = BTreeMap<String, String>;

const KEY_BYTES_MAX: usize = 4096;
const CONNECT_SECS: u64 = 30;
const ERROR_CODE_BYTES_MAX: usize = 64;
const REFUSAL_BYTES_MAX: u64 = 4096;
const API: &str = "https://api.inference.boundless.network/v1";
const TIMEOUT_SECS: u64 = CALL_MS_MAX / 1000;
const CLOSED_SECS: u64 = 600;
const LIST_SECS: u64 = 3;
const LEAVE_SECS: u64 = 600;
const SHOWN_EVERY: Duration = Duration::from_millis(700);
const LIST_BYTES_MAX: u64 = 128 * 1024;
const LOOKS_MS: [u64; 3] = [LISTED_MS, 2_000, 5_000];
const _: () = {
    assert!(CONNECT_SECS * 1000 < PATIENCE_MS);
    assert!(TIMEOUT_SECS * 1000 == CALL_MS_MAX);
    assert!(PATIENCE_MS + REQUEST_BYTES_MAX as u64 / 10 < TIMEOUT_SECS * 1000);
    assert!(LIST_SECS < CONNECT_SECS);
    assert!(LOOKS_MS[0] >= LISTED_MS);
    assert!(LOOKS_MS[0] + LOOKS_MS[1] < SURE_MS);
    assert!(LOOKS_MS[0] + LOOKS_MS[1] + LOOKS_MS[2] > SURE_MS);
    assert!(WAIT_SECS_MAX < TIMEOUT_SECS);
    assert!(CLOSED_SECS < WAIT_SECS_MAX);
    assert!(LEAVE_SECS < WAIT_SECS_MAX);
    assert!(ERROR_CODE_BYTES_MAX as u64 <= REFUSAL_BYTES_MAX);
    assert!(REFUSAL_BYTES_MAX <= LIST_BYTES_MAX);
    assert!(PAYLOAD_BYTES_MAX < REQUEST_BYTES_MAX);
    assert!(LIST_BYTES_MAX <= REPLY_BYTES_MAX);
};

#[derive(Clone)]
pub struct Boundless<'a> {
    pace: &'a Pace,
    agent: ureq::Agent,
    api: String,
    keys: Keys,
    stop: fn() -> bool,
    failure_usage: Option<Usage>,
}

struct Call {
    profile: Profile,
    request: u64,
    sent_bytes: usize,
    received_bytes: usize,
    wait_ms: u64,
    started: Instant,
    flow: Flow,
}

impl Call {
    fn new(profile: Profile, request: u64, payload: &Value, asked: Instant) -> Self {
        assert!(request > 0);
        let sent_bytes = payload.to_string().len();
        assert!(sent_bytes <= REQUEST_BYTES_MAX);
        let started = Instant::now();
        assert!(started >= asked);
        let flow = Flow::new(sent_bytes);
        assert!(flow.first_ms.is_none());
        assert!(flow.until_ms < TIMEOUT_SECS * 1000);
        Self {
            profile,
            request,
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
            request: Some(self.request),
            ..usage
        }
    }
}

pub(crate) fn keys(warn: bool) -> Result<Keys> {
    let names = budget::keys(&storage_home()?)?;
    let mut keys = Keys::new();
    assert!(!names.is_empty());
    for name in &names {
        let key = std::env::var(name).unwrap_or_default();
        let is_key =
            (1..=KEY_BYTES_MAX).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic());
        if is_key && !keys.values().any(|known| *known == key) {
            keys.insert(name.clone(), key);
        } else if warn {
            eprintln!("{name} holds no key of its own, so nothing is sent with it");
        }
    }
    let names = names.join(" or ");
    ensure!(!keys.is_empty(), "export {names} before attaching");
    assert!(keys.values().all(|key| key.len() <= KEY_BYTES_MAX));
    Ok(keys)
}

pub fn settle_due(due: Vec<Sent>, stop: fn() -> bool) -> Result<bool> {
    assert!(!due.is_empty());
    assert!(due.len() <= symbiote_core::request::OPEN_MAX);
    let local = keys(false)?;
    let now = symbiote_engine::now_ms()?;
    let available =
        |sent: &Sent| local.contains_key(&sent.key) || sent.reconcile(None, &[], now).is_some();
    if !due.iter().any(available) {
        return Ok(false);
    }
    let pace = Pace::inference()?;
    Boundless::at(API, local, &pace, stop).settle_due(due)
}

impl<'a> Boundless<'a> {
    pub fn from_env(pace: &'a Pace, stop: fn() -> bool) -> Result<Self> {
        assert!(API.starts_with("https://"));
        Ok(Self::at(API, keys(false)?, pace, stop))
    }

    pub fn at(api: &str, keys: Keys, pace: &'a Pace, stop: fn() -> bool) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(CONNECT_SECS)))
            .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS + 1)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Self::over(api, keys, pace, stop, config.into())
    }

    pub fn over(
        api: &str,
        keys: Keys,
        pace: &'a Pace,
        stop: fn() -> bool,
        agent: ureq::Agent,
    ) -> Self {
        assert!(!api.ends_with('/'));
        assert!(!keys.is_empty());
        Self {
            pace,
            agent,
            api: api.to_owned(),
            keys,
            stop,
            failure_usage: None,
        }
    }

    fn cancelled(&self) -> bool {
        (self.stop)()
    }

    fn sleep_secs(&self, secs: u64) -> Result<()> {
        assert!(secs > 0);
        assert!(secs <= WAIT_SECS_MAX);
        for _ in 0..secs {
            if self.cancelled() {
                return Err(BudgetStop::CANCELLED.into());
            }
            self.pace.sleep_ms(1_000);
        }
        Ok(())
    }

    fn reserve(&self, request: Request<'_>) -> Result<Sent> {
        let mut waited_ms: u64 = 0;
        loop {
            if let Ok(due) = self.pace.due() {
                let _ = self.settle_due(due);
            }
            if self.cancelled() {
                return Err(BudgetStop::CANCELLED.into());
            }
            let local = |key: &str| self.keys.contains_key(key);
            let sent = self.pace.reserve(
                request.profile.id,
                request.origin,
                request.last_request,
                local,
            );
            let delay = match sent? {
                Ok(sent) => {
                    if let Some(prior) = request.last_request {
                        let at = sent.at_ms;
                        let _ = writeln!(std::io::stderr().lock(), "tool-next-v1 {prior} {at}");
                    }
                    return Ok(sent);
                }
                Err(wait_ms) => wait_ms,
            };
            assert!(delay > 0);
            waited_ms = waited_ms.saturating_add(delay);
            assert!(waited_ms >= delay);
            if waited_ms > WAIT_SECS_MAX * 1000 {
                return Err(BudgetStop("inference limit").into());
            }
            if delay >= 1000 {
                self.sleep_secs(delay / 1000)?;
            }
            if !delay.is_multiple_of(1000) {
                self.pace.sleep_ms(delay % 1000);
            }
        }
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
        let limit_hdr = response
            .headers()
            .get("ratelimit")
            .and_then(|v| v.to_str().ok());
        let hints = parse_ratelimit(limit_hdr);
        let limited = hints.window_exhausted || limit_hdr.is_some_and(|s| !s.trim().is_empty());
        let message = rejection_message(response);
        let (kind, least) = if response.status().as_u16() == 429 {
            (refusal(seconds, limited, &message), 1)
        } else {
            (Refusal::Other, CLOSED_SECS)
        };
        let wait = seconds.max(hints.reset_secs.unwrap_or_default()).max(least);
        assert!(wait >= seconds);
        let free_ms = self.pace.refused(sent, kind, wait)?;
        Ok(free_ms.div_ceil(1000).max(1))
    }

    fn bearer(&self, sent: &Sent) -> Option<String> {
        assert!(!sent.key.is_empty());
        let key = self.keys.get(&sent.key)?;
        assert!(!key.is_empty());
        Some(format!("Bearer {key}"))
    }

    fn post(&self, payload: &Value, call: &Call, bearer: &str) -> Result<HttpReply> {
        assert_eq!(payload["model"], call.profile.id);
        assert_eq!(payload["stream"], true);
        assert_eq!(payload["stream_options"]["include_usage"], true);
        let patience = Some(Duration::from_millis(call.flow.until_ms));
        self.agent
            .post(format!("{}/chat/completions", self.api))
            .config()
            .timeout_recv_response(patience)
            .timeout_per_read(patience)
            .build()
            .header("Authorization", bearer)
            .send_json(payload)
            .map_err(|_| anyhow::anyhow!("Boundless transport error"))
    }

    fn send(&mut self, request: Request<'_>) -> Result<Response> {
        let mut payload = encode(request)?;
        payload["stream"] = json!(true);
        payload["stream_options"] = json!({"include_usage": true});
        if serde_json::to_vec(&payload)?.len() > REQUEST_BYTES_MAX {
            return Err(
                anyhow::anyhow!("inference request too large").context(Fault::ContextOverflow)
            );
        }
        assert_eq!(payload["stream"], true);
        self.failure_usage = None;
        let asked = Instant::now();
        let sent = self.reserve(request)?;
        assert_eq!(sent.model, request.profile.id);
        assert!(sent.charge.is_none());
        let bearer = self.bearer(&sent).expect("reserved an unavailable key");
        let mut call = Call::new(request.profile, sent.id, &payload, asked);
        let error = match self.post(&payload, &call, &bearer) {
            Err(error) => error,
            Ok(response) if !response.status().is_success() => {
                return Err(self.reject(sent, response, call)?);
            }
            Ok(response) => {
                self.observe_limits(&response, &sent)?;
                match self.read_reply(response, &mut call, request.origin) {
                    Ok(reply) => return self.finished(request, sent, call, reply),
                    Err(error) => error,
                }
            }
        };
        Err(self.unfinished(&sent, call, error)?)
    }

    fn finished(
        &mut self,
        request: Request<'_>,
        sent: Sent,
        call: Call,
        reply: Value,
    ) -> Result<Response> {
        assert!(call.received_bytes > 0 || call.flow.first_ms.is_none());
        let usage = call.timed(usage(call.profile, &reply));
        let reply = decode_measured(reply, usage);
        let kept = reply.iter().try_for_each(|reply| request.kept(reply));
        match usage.nano_usd() {
            Some(nano_usd) => self.pace.settle(&sent, &Charge::Answered(nano_usd))?,
            None => self.pace.ended(&sent)?,
        }
        assert!(self.failure_usage.is_none());
        let reply = kept.and(reply);
        reply.inspect_err(|_| self.failure_usage = Some(usage))
    }

    fn reject(&mut self, sent: Sent, mut response: HttpReply, call: Call) -> Result<anyhow::Error> {
        let code = response.status().as_u16();
        assert!(!response.status().is_success());
        if matches!(code, 401..=403 | 429) {
            let seconds = self.refused(&sent, &mut response)?;
            assert!(seconds > 0);
            let why = match code {
                402 => "HTTP 402 budget exceeded",
                429 => "HTTP 429",
                _ => "a refused key",
            };
            let error = anyhow::Error::new(BudgetStop(why));
            return Ok(error.context(Fault::RateLimited(seconds)));
        }
        if !matches!(code, 400 | 404 | 405 | 413 | 415 | 422) {
            assert_eq!(call.received_bytes, 0);
            let error = anyhow::anyhow!("Boundless HTTP {code}");
            return self.unfinished(&sent, call, error);
        }
        assert!(response.status().is_client_error());
        self.pace.settle(&sent, &Charge::Refused)?;
        let body = rejection_message(&mut response);
        if code == 404 && body.to_ascii_lowercase().contains("capacity") {
            return Ok(anyhow::anyhow!("model_at_capacity").context(Fault::Capacity));
        }
        let fault = if code == 413 || code == 400 && is_context_overflow(&body) {
            Fault::ContextOverflow
        } else if code == 400 {
            Fault::UnsupportedHistory
        } else {
            Fault::Rejected
        };
        let details = error_code(&body)
            .map(|name| format!(" ({name})"))
            .unwrap_or_default();
        Ok(anyhow::anyhow!("Boundless HTTP {code}{details}").context(fault))
    }

    fn settle_due(&self, due: Vec<Sent>) -> Result<bool> {
        let mut paid = false;
        for sent in due {
            if self.cancelled() {
                break;
            }
            assert!(sent.id > 0);
            assert!(sent.charge.is_none());
            if self.keys.contains_key(&sent.key) {
                paid |= self.look_up(&sent)?.is_some();
            } else if sent.reconcile(None, &[], self.pace.now_ms()?).is_some() {
                self.pace.claim(&sent, None)?;
            }
        }
        Ok(paid)
    }

    fn look_up(&self, sent: &Sent) -> Result<Option<Usage>> {
        let found = self.listed(sent).map(|rows| rows.into_iter().unzip());
        let known: Option<&(Vec<Listed>, Vec<Usage>)> = found.as_ref().ok();
        let charge = self.pace.claim(sent, known.map(|(rows, _)| &rows[..]))?;
        let Ok((rows, usages)) = found else {
            return Ok(None);
        };
        assert_eq!(rows.len(), usages.len());
        let Some(Charge::Listed(own)) = charge else {
            return Ok(None);
        };
        let place = rows.iter().position(|row| row.id == own.id);
        Ok(place.map(|place| usages[place]))
    }

    fn listed(&self, sent: &Sent) -> Result<Vec<(Listed, Usage)>> {
        let Some(profile) = resolve(&sent.model) else {
            return Ok(vec![]);
        };
        let bearer = self.bearer(sent).context("no key to ask with")?;
        let from = sent.at_ms.saturating_sub(GROUP_MS) / 1000;
        let to = (sent.at_ms + GROUP_MS) / 1000 + 1;
        assert!((from..to).contains(&(sent.at_ms / 1000)));
        assert!(!sent.model.contains(['&', '?', '#', ' ']));
        let (api, model) = (&self.api, &sent.model);
        let url = format!("{api}/requests?model={model}&start={from}&end={to}&limit=100");
        let mut response = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(Duration::from_secs(LIST_SECS)))
            .build()
            .header("Authorization", bearer)
            .call()?;
        ensure!(response.status().is_success(), "no request list");
        let body = response.body_mut().with_config().limit(LIST_BYTES_MAX);
        listed(profile, &body.read_json()?)
    }

    fn observe_limits(&self, response: &HttpReply, sent: &Sent) -> Result<()> {
        assert!(response.status().is_success());
        let limit = response.headers().get("ratelimit");
        let hints = parse_ratelimit(limit.and_then(|v| v.to_str().ok()));
        if hints.min_remaining.is_some() {
            self.pace.observe_limits(sent, hints)?;
        }
        Ok(())
    }

    fn read_reply(
        &self,
        mut response: HttpReply,
        call: &mut Call,
        origin: Option<&Origin>,
    ) -> Result<Value> {
        assert!(response.status().is_success());
        let is_sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("event-stream"));
        if is_sse {
            let reader = BufReader::new(response.into_body().into_reader());
            let mut left: Option<Instant> = None;
            let (mut shown, mut shown_at) = (0, Instant::now());
            let reply = parse_sse(reader, |bytes, said| {
                if said.len() > shown && shown_at.elapsed() >= SHOWN_EVERY {
                    origin.inspect(|own| own.show(said));
                    (shown, shown_at) = (said.len(), Instant::now());
                }
                call.received_bytes = bytes;
                if self.cancelled() {
                    left.get_or_insert_with(Instant::now);
                }
                call.stalled() || left.is_some_and(|at| at.elapsed().as_secs() >= LEAVE_SECS)
            });
            if shown > 0 {
                origin.inspect(|own| own.show(""));
            }
            reply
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
        sent: &Sent,
        mut call: Call,
        error: anyhow::Error,
    ) -> Result<anyhow::Error> {
        assert_eq!(call.request, sent.id);
        assert!(self.failure_usage.is_none());
        let stalled = call.stalled() && !self.cancelled();
        self.pace.ended(sent)?;
        let mut known = None;
        for wait_ms in LOOKS_MS {
            self.pace.sleep_ms(wait_ms);
            known = self.look_up(sent).unwrap_or_default();
            if known.is_some() || stalled || self.cancelled() {
                break;
            }
        }
        self.failure_usage = Some(Usage {
            stalled,
            ..call.timed(known.unwrap_or_default())
        });
        Ok(if stalled {
            let error = anyhow::anyhow!("Boundless stream stalled").context(StreamFailure);
            error.context(Fault::Rejected)
        } else if self.cancelled() {
            error.context(BudgetStop::CANCELLED)
        } else if known.is_some() {
            error.context(Fault::Lost)
        } else {
            error.context(BudgetStop::LOST)
        })
    }
}

fn rejection_message(response: &mut HttpReply) -> String {
    assert!(response.status().is_client_error());
    let body = response.body_mut().with_config().limit(REFUSAL_BYTES_MAX);
    let body = body.read_to_vec().unwrap_or_default();
    assert!(body.len() as u64 <= REFUSAL_BYTES_MAX);
    String::from_utf8(body).unwrap_or_default()
}

fn error_code(body: &str) -> Option<String> {
    assert!(body.len() as u64 <= REFUSAL_BYTES_MAX);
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

fn is_context_overflow(body: &str) -> bool {
    assert!(body.len() as u64 <= REFUSAL_BYTES_MAX);
    const CODES: [&str; 6] = [
        "context_length_exceeded",
        "context_window_exceeded",
        "prompt_too_long",
        "input_too_long",
        "tokens_limit_exceeded",
        "payload_too_large",
    ];
    const PHRASES: [&str; 18] = [
        "context_length_exceeded",
        "context_window_exceeded",
        "maximum context length",
        "context length exceeded",
        "context window exceeded",
        "exceeds the context window",
        "exceeds the maximum context",
        "exceeds maximum context",
        "max context length",
        "prompt is too long",
        "prompt too long",
        "input is too long",
        "too many tokens",
        "token limit exceeded",
        "exceeds the token limit",
        "exceeds token limit",
        "exceeded model token limit",
        "maximum token limit",
    ];
    let by_code = error_code(body).is_some_and(|code| {
        let lower = code.to_ascii_lowercase();
        CODES.iter().any(|known| *known == lower)
    });
    let lower = body.to_ascii_lowercase();
    let by_phrase = PHRASES.iter().any(|phrase| lower.contains(phrase));
    assert!(lower.len() as u64 <= REFUSAL_BYTES_MAX);
    by_code || by_phrase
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

    fn need(&self) -> f64 {
        let need = self.pace.need().unwrap_or_else(|why| {
            eprintln!("Could not read what is left: {why:#}");
            0.0
        });
        assert!(need >= -1.0);
        assert!(need <= 1.0);
        need
    }

    fn pause(&mut self, secs: u64) -> Result<()> {
        self.sleep_secs(secs)
    }

    fn run_parallel<T: Send>(
        &mut self,
        first: impl FnOnce(&mut Self) -> Result<T> + Send,
        second: impl FnOnce(&mut Self) -> Result<T> + Send,
    ) -> (Result<T>, Option<Result<T>>) {
        assert!(self.failure_usage.is_none());
        let mut left = self.clone();
        let mut right = self.clone();
        std::thread::scope(|scope| {
            let h1 = scope.spawn(move || first(&mut left));
            let h2 = scope.spawn(move || second(&mut right));
            let stopped = |_| Err(anyhow::anyhow!("panel worker stopped"));
            let r1 = h1.join().unwrap_or_else(stopped);
            let r2 = h2.join().unwrap_or_else(stopped);
            (r1, Some(r2))
        })
    }
}
