mod auth;

use self::auth::{Auth, Credentials, validate_domain};
use crate::sandbox::{Availability, Capacity, OUTPUT_BYTES_MAX, Sandbox, Unavailable};
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use symbiote_core::schedule::WORKERS_MAX;
use symbiote_engine::{RUNNER, bounded, now_ms, process};

const DEFAULT_TEMPLATE: &str = "base";
const TEMPLATE_BYTES_MAX: usize = 64;
const SANDBOX_ID_BYTES_MAX: usize = 128;
const ENVD_PORT: u16 = 49983;
const LOGIN_SECS_MAX: u64 = 600;
const LOGIN_POLL_MS: u64 = 200;
const TIMEOUT_SECS: u64 = 1200;
const STARTUP_SECS: u64 = 180;
const RUN_SECS: u64 = TIMEOUT_SECS + STARTUP_SECS;
const ARCHIVE_TIMEOUT_SECS: u64 = 120;
const ARCHIVE_BYTES_MAX: usize = 128 * 1024 * 1024;
const ARCHIVE_OUTPUT_MAX: usize = 64 * 1024;
const API_TIMEOUT_SECS: u64 = 30;
const UPLOAD_TIMEOUT_SECS: u64 = 180;
const KILL_TIMEOUT_SECS: u64 = 15;
const API_REPLY_BYTES_MAX: u64 = 256 * 1024;
const BUSY_RETRY_MS: u64 = 30_000;
const UNAVAILABLE: Unavailable = Unavailable("e2b_unavailable");

const _: () = {
    assert!(TIMEOUT_SECS > 0);
    assert!(RUN_SECS > TIMEOUT_SECS);
    assert!(STARTUP_SECS < TIMEOUT_SECS);
    assert!(API_TIMEOUT_SECS < UPLOAD_TIMEOUT_SECS);
    assert!(KILL_TIMEOUT_SECS < API_TIMEOUT_SECS);
    assert!(LOGIN_POLL_MS > 0);
    assert!(LOGIN_POLL_MS < LOGIN_SECS_MAX * 1000);
    assert!(BUSY_RETRY_MS > 0);
    assert!(WORKERS_MAX > 0);
};

static ARCHIVE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct E2b {
    template: String,
    concurrency_max: usize,
}

#[derive(Deserialize)]
struct CreatedSandbox {
    #[serde(rename = "sandboxID")]
    sandbox_id: String,
    #[serde(rename = "envdAccessToken")]
    envd_access_token: Option<String>,
    domain: Option<String>,
}

struct TempArchive(PathBuf);

impl Drop for TempArchive {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct ActiveSandbox {
    id: String,
    domain: String,
    envd_token: Option<String>,
    creds: Credentials,
    killed: bool,
}

impl ActiveSandbox {
    fn kill_now(&mut self) {
        if self.killed {
            return;
        }
        self.killed = true;
        assert!(!self.id.is_empty());
        assert!(!self.creds.domain.is_empty());
        let agent = http_agent(KILL_TIMEOUT_SECS);
        let url = format!("https://api.{}/sandboxes/{}", self.creds.domain, self.id);
        let req = with_auth(agent.delete(&url), &self.creds.auth);
        let _ = req.call();
    }
}

impl Drop for ActiveSandbox {
    fn drop(&mut self) {
        self.kill_now();
    }
}

impl E2b {
    pub fn new(template: Option<String>, concurrency_max: Option<usize>) -> Result<Self> {
        let template = template.unwrap_or_else(|| DEFAULT_TEMPLATE.to_owned());
        ensure!(
            (1..=TEMPLATE_BYTES_MAX).contains(&template.len())
                && template.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'-' | b'_')),
            "invalid E2B template"
        );
        let concurrency_max = concurrency_max.unwrap_or(WORKERS_MAX);
        ensure!(
            (1..=WORKERS_MAX).contains(&concurrency_max),
            "invalid E2B concurrency limit"
        );
        assert!(!template.is_empty());
        assert!(concurrency_max <= WORKERS_MAX);
        Ok(Self {
            template,
            concurrency_max,
        })
    }

    pub fn login() -> Result<()> {
        Self::authenticate().context(UNAVAILABLE)
    }

    fn authenticate() -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(LOGIN_SECS_MAX);
        let mut child = process::without_model_key(Command::new("e2b").args(["auth", "login"]))
            .spawn()
            .context("install the E2B CLI")?;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "E2B login failed");
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                child.kill()?;
                child.wait()?;
                anyhow::bail!("E2B login timed out");
            }
            let pause = remaining.min(Duration::from_millis(LOGIN_POLL_MS));
            assert!(!pause.is_zero());
            assert!(pause <= remaining);
            std::thread::sleep(pause);
        }
    }

    fn execute(&self, root: &Path) -> Result<Vec<u8>> {
        assert!(Path::new(RUNNER).is_relative());
        assert_eq!(Path::new(RUNNER).components().count(), 1);
        let creds = auth::load()?;
        let archive = pack_snapshot(root)?;
        let bytes = bounded(&archive.0, ARCHIVE_BYTES_MAX).context("oversized snapshot archive")?;
        let mut sandbox = create_sandbox(&creds, &self.template)?;
        upload_archive(&sandbox, &bytes)?;
        let remote = format!(
            "mkdir -p /tmp/symbiote-work \
             && tar -xzf /tmp/symbiote.tar.gz -C /tmp/symbiote-work \
             && cd /tmp/symbiote-work \
             && python3 -I {RUNNER}"
        );
        let output = process::run(
            Command::new("e2b").args(["sandbox", "exec", &sandbox.id, "sh", "-c", &remote]),
            vec![],
            OUTPUT_BYTES_MAX,
            RUN_SECS,
        )?;
        sandbox.kill_now();
        assert!(output.len() <= OUTPUT_BYTES_MAX);
        Ok(output)
    }
}

impl Sandbox for E2b {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        self.execute(root).context(UNAVAILABLE)
    }
}

impl Capacity for E2b {
    fn name(&self) -> &'static str {
        "e2b"
    }

    fn unavailable(&self) -> Unavailable {
        UNAVAILABLE
    }

    fn available(&self) -> Result<Availability> {
        let creds = auth::load()?;
        let running = running_sandboxes(&creds)?;
        let available = self
            .concurrency_max
            .saturating_sub(running)
            .min(WORKERS_MAX);
        let now = now_ms()?;
        let retry_at_ms = if available == 0 {
            now.saturating_add(BUSY_RETRY_MS)
        } else {
            0
        };
        assert!(available <= WORKERS_MAX);
        assert!(available > 0 || retry_at_ms > now);
        Ok(Availability {
            parallel_starts: available,
            blocked: None,
            retry_at_ms,
            monthly: None,
            details: json!({
                "template": self.template,
                "running_sandboxes": running,
                "concurrency_max": self.concurrency_max,
                "available_slots": available,
            }),
        })
    }
}

fn http_agent(timeout_secs: u64) -> ureq::Agent {
    assert!(timeout_secs > 0);
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .max_redirects(0)
        .user_agent("Symbiote CLI")
        .build();
    ureq::Agent::new_with_config(config)
}

fn with_auth<B>(req: ureq::RequestBuilder<B>, auth: &Auth) -> ureq::RequestBuilder<B> {
    match auth {
        Auth::ApiKey(key) => {
            assert!(!key.is_empty());
            req.header("X-API-Key", key)
        }
        Auth::Bearer { token, team_id } => {
            assert!(!token.is_empty());
            assert!(!team_id.is_empty());
            req.header("Authorization", format!("Bearer {token}"))
                .header("X-Team-ID", team_id)
        }
    }
}

fn pack_snapshot(root: &Path) -> Result<TempArchive> {
    ensure!(root.is_dir(), "missing snapshot directory");
    let seq = ARCHIVE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stamp = now_ms()?;
    let path = std::env::temp_dir().join(format!(
        "symbiote-e2b-{}-{stamp}-{seq}.tar.gz",
        std::process::id()
    ));
    let archive = TempArchive(path);
    let output = process::run(
        Command::new("tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf"])
            .arg(&archive.0)
            .arg("-C")
            .arg(root)
            .arg("."),
        vec![],
        ARCHIVE_OUTPUT_MAX,
        ARCHIVE_TIMEOUT_SECS,
    )
    .context("cannot archive snapshot")?;
    assert!(output.len() <= ARCHIVE_OUTPUT_MAX);
    let bytes = fs::metadata(&archive.0)?.len();
    ensure!(
        bytes > 0 && bytes <= ARCHIVE_BYTES_MAX as u64,
        "snapshot archive out of bounds"
    );
    Ok(archive)
}

fn create_sandbox(creds: &Credentials, template: &str) -> Result<ActiveSandbox> {
    assert!(!template.is_empty());
    let agent = http_agent(API_TIMEOUT_SECS);
    let url = format!("https://api.{}/v2/sandboxes", creds.domain);
    let payload = json!({
        "templateID": template,
        "timeout": TIMEOUT_SECS,
    });
    let mut response = with_auth(agent.post(&url), &creds.auth)
        .send_json(&payload)
        .map_err(|e| anyhow!("E2B create sandbox failed: {e}"))?;
    ensure!(
        response.status().is_success(),
        "E2B create sandbox rejected"
    );
    let created: CreatedSandbox = response
        .body_mut()
        .with_config()
        .limit(API_REPLY_BYTES_MAX)
        .read_json()
        .context("malformed E2B sandbox response")?;
    ensure!(
        (1..=SANDBOX_ID_BYTES_MAX).contains(&created.sandbox_id.len())
            && created
                .sandbox_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid E2B sandbox id"
    );
    let domain = created.domain.unwrap_or_else(|| creds.domain.clone());
    validate_domain(&domain)?;
    assert!(!created.sandbox_id.is_empty());
    Ok(ActiveSandbox {
        id: created.sandbox_id,
        domain,
        envd_token: created.envd_access_token,
        creds: creds.clone(),
        killed: false,
    })
}

fn upload_archive(sandbox: &ActiveSandbox, bytes: &[u8]) -> Result<()> {
    assert!(!bytes.is_empty());
    assert!(bytes.len() <= ARCHIVE_BYTES_MAX);
    let agent = http_agent(UPLOAD_TIMEOUT_SECS);
    let url = format!(
        "https://{ENVD_PORT}-{}.{}/files?path=/tmp/symbiote.tar.gz&username=user",
        sandbox.id, sandbox.domain
    );
    let mut req = agent
        .post(&url)
        .header("Content-Type", "application/octet-stream");
    if let Some(token) = &sandbox.envd_token {
        req = req.header("X-Access-Token", token);
    }
    let response = req
        .send(bytes)
        .map_err(|e| anyhow!("E2B archive upload failed: {e}"))?;
    ensure!(
        response.status().is_success(),
        "E2B archive upload rejected"
    );
    Ok(())
}

fn running_sandboxes(creds: &Credentials) -> Result<usize> {
    let agent = http_agent(API_TIMEOUT_SECS);
    let url = format!("https://api.{}/v2/sandboxes?state=running", creds.domain);
    let mut response = with_auth(agent.get(&url), &creds.auth)
        .call()
        .map_err(|e| anyhow!("E2B capacity query failed: {e}"))?;
    ensure!(
        response.status().is_success(),
        "E2B capacity query rejected"
    );
    let entries: Vec<Value> = response
        .body_mut()
        .with_config()
        .limit(API_REPLY_BYTES_MAX)
        .read_json()
        .context("malformed E2B sandbox list")?;
    assert!(entries.len() <= API_REPLY_BYTES_MAX as usize);
    Ok(entries.len())
}
