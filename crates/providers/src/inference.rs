use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use symbiote_core::{Claim, Edit, Reply, Step};
use symbiote_engine::{Plan, Snapshot};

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
}

fn finding(data: Value) -> Result<Option<Claim>> {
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
            && claim.probe.contains("bun:test")
            && claim.probe.contains("expect(")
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

pub fn ask(model: &mut impl Model, step: &Step, plan: &Plan, snapshot: &Snapshot) -> Result<Reply> {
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
    let user = json!({"path":plan.target,"probe_path":snapshot.probe_path,"source":snapshot.source,
        "neighbor":snapshot.neighbor,"evidence":evidence});
    let reply = model.complete(json!({
        "model":id,"max_tokens":REPLY_TOKENS_MAX, "stream":false,
        "messages":[{"role":"system","content":system},{"role":"user","content":user.to_string()}]
    }))?;
    let data = content(&reply)?;
    let vote = || -> Result<bool> {
        Ok(serde_json::from_value::<Vote>(data.clone())
            .map_err(|_| anyhow::anyhow!("invalid vote"))?
            .approve)
    };
    match step {
        Step::Hunt => Ok(Reply::Hunt(finding(data)?)),
        Step::Judge(_) => Ok(Reply::Judge(vote()?)),
        Step::Review(_) => Ok(Reply::Review(vote()?)),
        Step::Repair(_) => {
            let edit = serde_json::from_value::<Edit>(data)
                .ok()
                .filter(|e| snapshot.patched(e).is_some());
            Ok(Reply::Repair(edit))
        }
        _ => bail!("invalid response stage"),
    }
}
