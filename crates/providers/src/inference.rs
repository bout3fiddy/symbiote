use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use symbiote_core::{Claim, Edit, Reply, Step};
use symbiote_engine::{Choice, Meter, Plan, Runtime, Snapshot};

const CHAT_URL: &str = "https://api.inference.boundless.network/v1/chat/completions";
const HUNTER: &str = "deepseek/deepseek-v4.1-flash-1214";
const JUDGE: &str = "glm-5.3-flash";
const REPLY_BYTES_MAX: u64 = 512 * 1024;
const REPLY_TOKENS_MAX: usize = 8192;
const TITLE_BYTES_MAX: usize = 160;
const PROBE_BYTES_MAX: usize = 4096;
const TIMEOUT_SECS: u64 = 240;

pub trait Model {
    fn complete(&mut self, request: Value) -> Result<Value>;
}

pub struct Boundless {
    agent: ureq::Agent,
    key: String,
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

impl Boundless {
    pub fn from_env() -> Result<Self> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
            .max_redirects(0)
            .build();
        Ok(Self {
            agent: ureq::Agent::new_with_config(config),
            key: key()?,
        })
    }
}

impl Model for Boundless {
    fn complete(&mut self, request: Value) -> Result<Value> {
        let mut response = self
            .agent
            .post(CHAT_URL)
            .header("Authorization", format!("Bearer {}", self.key))
            .send_json(request)
            .map_err(|error| match error {
                ureq::Error::StatusCode(code) => anyhow::anyhow!("Boundless HTTP {code}"),
                _ => anyhow::anyhow!("Boundless transport error"),
            })?;
        ensure!(
            response.status().is_success(),
            "unexpected Boundless response"
        );
        response
            .body_mut()
            .with_config()
            .limit(REPLY_BYTES_MAX)
            .read_json()
            .map_err(|_| anyhow::anyhow!("invalid or oversized Boundless response"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vote {
    approve: bool,
    reason: Option<String>,
}

fn usage(meter: &mut Meter, reply: &Value) {
    let count = |key: &str| {
        reply["usage"][key]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
    };
    meter.input_tokens = count("prompt_tokens");
    meter.output_tokens = count("completion_tokens");
    meter.reported_usd = reply["usage"]["cost_usd"]
        .as_f64()
        .filter(|v| (0.0..=1e6).contains(v));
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
    usage(meter, &reply);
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
    usage(meter, &reply);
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
