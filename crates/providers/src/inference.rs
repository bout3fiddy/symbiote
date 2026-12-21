use crate::{
    budget::Pace,
    pricing::{HUNTER, JUDGE, allowed, usage},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use symbiote_core::pace::{Account, refusal};
use symbiote_core::{Claim, Edit, Reply, Step};
use symbiote_engine::{BudgetStop, Choice, Meter, Plan, Runtime, Snapshot, now_ms};

const CHAT_URL: &str = "https://api.inference.boundless.network/v1/chat/completions";
const REPLY_BYTES_MAX: u64 = 512 * 1024;
const REPLY_TOKENS_MAX: usize = 8192;
const TITLE_BYTES_MAX: usize = 160;
const PROBE_BYTES_MAX: usize = 4096;
const TIMEOUT_SECS: u64 = 240;

pub trait Model {
    fn complete(&mut self, request: Value) -> Result<Value>;
}

const RETRIES_MAX: u64 = 3;
const WAIT_SECS_MAX: u64 = 150;
const REFUSAL_BYTES_MAX: u64 = 4096;

pub struct Boundless<'a> {
    pace: &'a mut Pace,
    agent: ureq::Agent,
    key: String,
    stop: fn() -> bool,
}

fn key() -> Result<String> {
    let key =
        std::env::var("BOUNDLESS_API_KEY").context("export BOUNDLESS_API_KEY before attaching")?;
    ensure!(
        !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()),
        "invalid BOUNDLESS_API_KEY"
    );
    Ok(key)
}

pub fn check_key() -> Result<()> {
    key().map(drop)
}

impl<'a> Boundless<'a> {
    pub fn from_env(pace: &'a mut Pace, stop: fn() -> bool) -> Result<Self> {
        ensure!(pace.wait_ms == 0, "provider budget paused");
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Ok(Self {
            pace,
            agent: ureq::Agent::new_with_config(config),
            key: key()?,
            stop,
        })
    }

    fn reserve(&mut self) -> Result<Account> {
        if (self.stop)() {
            return Err(BudgetStop("cancelled").into());
        }
        let now = now_ms()?;
        self.pace.account.advance(now);
        let before = self.pace.account;
        if before.call_wait_ms(now) > 0 {
            return Err(BudgetStop("inference limit").into());
        }
        self.pace.account.debit(None, now);
        self.pace.save()?;
        Ok(before)
    }

    fn refused(
        &mut self,
        mut before: Account,
        response: &mut ureq::http::Response<ureq::Body>,
    ) -> Result<u64> {
        let seconds = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or_default();
        let limited = response
            .headers()
            .get("ratelimit")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| !s.trim().is_empty());
        let message = response
            .body_mut()
            .with_config()
            .limit(REFUSAL_BYTES_MAX)
            .read_to_string()
            .unwrap_or_default();
        let now = now_ms()?;
        before.advance(now);
        let kind = refusal(seconds, limited, &message, before.jar.left_usd);
        before.refused(kind, seconds, now);
        self.pace.account = before;
        self.pace.save()?;
        Ok(seconds.max(1))
    }
}

impl Model for Boundless<'_> {
    fn complete(&mut self, request: Value) -> Result<Value> {
        ensure!(
            allowed(&request),
            "unpriced or unsupported inference request"
        );
        let model = request["model"].as_str().context("missing model")?;
        for attempt in 0..=RETRIES_MAX {
            let mut before = self.reserve()?;
            let mut response = self
                .agent
                .post(CHAT_URL)
                .header("Authorization", format!("Bearer {}", self.key))
                .send_json(&request)
                .map_err(|_| anyhow::anyhow!("Boundless transport error"))?;
            let status = response.status();
            if status.as_u16() == 429 {
                let seconds = self.refused(before, &mut response)?;
                if attempt == RETRIES_MAX || seconds > WAIT_SECS_MAX {
                    return Err(BudgetStop("HTTP 429").into());
                }
                for _ in 0..seconds {
                    if (self.stop)() {
                        return Err(BudgetStop("cancelled").into());
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                continue;
            }
            ensure!(status.is_success(), "Boundless HTTP {}", status.as_u16());
            let reply = response
                .body_mut()
                .with_config()
                .limit(REPLY_BYTES_MAX)
                .read_json()
                .map_err(|_| anyhow::anyhow!("invalid or oversized Boundless response"))?;
            if let Some(nano) = usage(model, &reply, &mut Meter::default()) {
                before.debit(Some(nano as f64 / 1e9), now_ms()?);
                self.pace.account = before;
                self.pace.save()?;
            }
            return Ok(reply);
        }
        bail!("Boundless retry limit")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vote {
    approve: bool,
    reason: Option<String>,
}

fn finding(runtime: Runtime, data: Value) -> Result<Option<Claim>> {
    ensure!(
        data.as_object()
            .is_some_and(|o| o.len() == 1 && o.contains_key("finding")),
        "invalid finding"
    );
    if data["finding"].is_null() {
        return Ok(None);
    }
    let claim: Claim = serde_json::from_value(data["finding"].clone())
        .map_err(|_| anyhow::anyhow!("invalid claim"))?;
    ensure!(
        !claim.title.trim().is_empty()
            && claim.title.len() <= TITLE_BYTES_MAX
            && !claim.title.chars().any(char::is_control),
        "invalid title"
    );
    ensure!(
        claim.probe.len() <= PROBE_BYTES_MAX
            && !claim.probe.trim().is_empty()
            && matches_format(runtime, &claim.probe)
            && !claim.probe.contains('\0'),
        "invalid probe"
    );
    Ok(Some(claim))
}

fn content(value: &Value) -> Result<Value> {
    let choice = &value["choices"][0];
    ensure!(choice["finish_reason"] == "stop", "incomplete inference");
    let text = choice["message"]["content"]
        .as_str()
        .context("missing model output")?
        .trim();
    let text = text
        .strip_prefix("```json")
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(text);
    serde_json::from_str(text).map_err(|_| anyhow::anyhow!("expected JSON from model"))
}

pub fn ask(
    model: &mut impl Model,
    step: &Step,
    plan: &Plan,
    snapshot: &Snapshot,
    meter: &mut Meter,
) -> Result<Reply> {
    let (id, system, evidence) = match step {
        Step::Hunt => (HUNTER, include_str!("../prompts/hunt.txt"), Value::Null),
        Step::Judge(proof) => (JUDGE, include_str!("../prompts/judge.txt"), json!(proof)),
        Step::Repair(proof) => (HUNTER, include_str!("../prompts/repair.txt"), json!(proof)),
        Step::Review(candidate) => (
            JUDGE,
            include_str!("../prompts/review.txt"),
            json!(candidate),
        ),
        _ => bail!("invalid inference stage"),
    };
    let system = format!(
        "{system}\nprobe_format\n{}",
        format_for(plan.recipe.runtime)
    );
    let user = json!({"path":plan.target,"probe_path":snapshot.probe_path,"source":snapshot.source,
        "guidance":plan.advice,"companions":snapshot.companions,
        "runtime":plan.recipe.runtime,"package":snapshot.package,
        "project_probe_format":plan.recipe.probe_format,"neighbor":snapshot.neighbor,"evidence":evidence});
    meter.model = Some(id.into());
    let reply = model.complete(json!({
        "model":id,"max_tokens":REPLY_TOKENS_MAX, "stream":false,
        "messages":[{"role":"system","content":system},{"role":"user","content":user.to_string()}]
    }))?;
    usage(id, &reply, meter);
    let data = content(&reply)?;
    let mut vote = || -> Result<bool> {
        let v = serde_json::from_value::<Vote>(data.clone())
            .map_err(|_| anyhow::anyhow!("invalid vote"))?;
        if let Some(reason) = v.reason {
            ensure!(
                if v.approve {
                    reason == "supported"
                } else {
                    matches!(
                        reason.as_str(),
                        "ambiguous" | "wrong_behavior" | "overfit" | "regression" | "incomplete"
                    )
                },
                "invalid vote reason"
            );
            meter.reason = Some(reason);
        }
        Ok(v.approve)
    };
    match step {
        Step::Hunt => Ok(Reply::Hunt(finding(plan.recipe.runtime, data)?)),
        Step::Judge(_) => Ok(Reply::Judge(vote()?)),
        Step::Review(_) => Ok(Reply::Review(vote()?)),
        Step::Repair(_) => {
            let edit = serde_json::from_value::<Edit>(data)
                .ok()
                .filter(|e| snapshot.patched(plan, e).is_some());
            Ok(Reply::Repair(edit))
        }
        _ => bail!("invalid response stage"),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    runtime: Runtime,
}

pub fn choose(model: &mut impl Model, options: &[Choice], meter: &mut Meter) -> Result<Runtime> {
    meter.model = Some(HUNTER.into());
    let reply = model.complete(json!({
        "model":HUNTER,"max_tokens":2048,"stream":false,
        "messages":[{"role":"system","content":include_str!("../prompts/discover.txt")},
        {"role":"user","content":serde_json::to_string(options)?}]
    }))?;
    usage(HUNTER, &reply, meter);
    let parsed: Selection = serde_json::from_value(content(&reply)?)
        .map_err(|_| anyhow::anyhow!("invalid runtime reply"))?;
    ensure!(
        options.iter().any(|o| o.runtime == parsed.runtime),
        "runtime outside discovered choices"
    );
    Ok(parsed.runtime)
}

fn format_for(rt: Runtime) -> &'static str {
    match rt {
        Runtime::Bun => include_str!("../prompts/bun.txt"),
        Runtime::Node => include_str!("../prompts/node.txt"),
        Runtime::Rust => include_str!("../prompts/rust.txt"),
        Runtime::Go => include_str!("../prompts/go.txt"),
        Runtime::Python => include_str!("../prompts/python.txt"),
        Runtime::Zig => include_str!("../prompts/zig.txt"),
        Runtime::Custom => include_str!("../prompts/custom.txt"),
    }
}

fn matches_format(rt: Runtime, probe: &str) -> bool {
    match rt {
        Runtime::Bun => probe.contains("bun:test") && probe.contains("expect("),
        Runtime::Node => {
            probe.contains("node:test")
                && probe.contains("strictEqual")
                && probe.contains("symbiote_probe")
        }
        Runtime::Rust => probe.contains("symbiote_probe") && probe.contains("assert_eq!"),
        Runtime::Go => probe.contains("TestSymbiote") && probe.contains("symbiote: "),
        Runtime::Python => probe.lines().any(|line| line.starts_with("assert ")),
        Runtime::Zig => probe.contains("symbiote_probe") && probe.contains("expectEqual("),
        Runtime::Custom => true,
    }
}
