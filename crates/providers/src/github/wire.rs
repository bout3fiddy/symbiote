use super::{CLIENT_ID, RECONNECT, failure, now};
use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use symbiote_core::device::{Failure, Grant, Waiting};
use symbiote_core::pace::HOUR_MS;
use symbiote_engine::{acceptance::Paused, now_ms};
use ureq::http::{Request, Response};
use ureq::middleware::{Middleware, MiddlewareNext};
use ureq::{Body, SendBody};

const START: &str = "https://github.com/login/device/code";
const VERIFY: &str = "https://github.com/login/device";
const EXCHANGE: &str = "https://github.com/login/oauth/access_token";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const TIMEOUT_SECS: u64 = 20;
pub(super) const RESPONSE_BYTES_MAX: u64 = 2 * 1024 * 1024;
const DEVICE_BYTES_MAX: usize = 512;
const CODE_BYTES: usize = 9;
const ATTEMPTS_MAX: usize = 900;
const QUIET_MS: u64 = 60_000;
const QUIET_HINTS: [&str; 3] = ["retry-after", "x-ratelimit-remaining", "x-ratelimit-reset"];
const _: () = {
    assert!(CODE_BYTES == 2 * 4 + 1);
    assert!(CODE_BYTES < DEVICE_BYTES_MAX);
    assert!(DEVICE_BYTES_MAX < super::VAULT_BYTES_MAX);
    assert!(super::VAULT_BYTES_MAX as u64 <= RESPONSE_BYTES_MAX);
    assert!(QUIET_MS < HOUR_MS);
};

#[derive(Deserialize)]
struct Device {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply<T> {
    Error { error: String },
    Ok(T),
}

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct Installations {
    total_count: u64,
    installations: Vec<Installation>,
}

#[derive(Deserialize)]
struct Installation {
    html_url: String,
    permissions: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub struct Identity {
    pub login: String,
    pub installations: u64,
    pub settings: Option<String>,
    pub permissions: BTreeMap<String, String>,
}

#[derive(Clone)]
pub(super) struct Api(pub(super) ureq::Agent);

struct Quiet<F>(AtomicU64, F);

pub fn quiet(clock: impl Fn() -> Result<u64> + Send + Sync + 'static) -> impl Middleware {
    Quiet(AtomicU64::new(0), clock)
}

#[derive(Debug)]
pub struct BranchRule;

impl std::fmt::Display for BranchRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHub branch rules require manual delivery")
    }
}

impl std::error::Error for BranchRule {}

#[derive(Debug)]
pub struct RetryAt(pub Instant);

impl std::fmt::Display for RetryAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitHub asked for a pause or could not be reached")
    }
}

impl std::error::Error for RetryAt {}

fn quiet_until(status: u16, hints: [Option<u64>; 3], told: &str, at_ms: u64) -> Option<u64> {
    assert!(status >= 400);
    let until_ms = match hints {
        _ if !matches!(status, 403 | 429) => return None,
        [Some(secs), ..] => at_ms.saturating_add(secs.saturating_mul(1_000)),
        [_, Some(0), Some(reset_secs)] => reset_secs.saturating_mul(1_000),
        _ if status == 429 || told.contains("rate limit") => at_ms + QUIET_MS,
        _ => return None,
    };
    let until_ms = until_ms.clamp(at_ms, at_ms + HOUR_MS);
    assert!(until_ms >= at_ms);
    Some(until_ms)
}

impl<F: Fn() -> Result<u64> + Send + Sync + 'static> Middleware for Quiet<F> {
    fn handle(
        &self,
        request: Request<SendBody<'_>>,
        next: MiddlewareNext<'_>,
    ) -> Result<Response<Body>, ureq::Error> {
        let now = || (self.1)().map_err(|error| ureq::Error::Other(error.into()));
        let asked =
            |ms| ureq::Error::Other(RetryAt(Instant::now() + Duration::from_millis(ms)).into());
        let left_ms = self.0.load(Ordering::Relaxed).saturating_sub(now()?);
        if left_ms > 0 {
            return Err(asked(left_ms.min(HOUR_MS)));
        }
        let writes_ref = request.method() == "PATCH"
            || request.method() == "POST" && request.uri().path().ends_with("/git/refs");
        let mut reply = next.handle(request)?;
        let status = reply.status().as_u16();
        if status < 400 {
            return Ok(reply);
        }
        let body = reply.body_mut().with_config().limit(RESPONSE_BYTES_MAX);
        let told = body.read_to_string().unwrap_or_default();
        let hint = |name| reply.headers().get(name)?.to_str().ok()?.parse().ok();
        let at_ms = now()?;
        let Some(until_ms) = quiet_until(status, QUIET_HINTS.map(hint), &told, at_ms) else {
            assert_ne!(status, 429);
            if writes_ref && matches!(status, 403 | 409 | 422) {
                let message = told.to_ascii_lowercase();
                if message.contains("must be made through a pull request")
                    || message.contains("approving review is required")
                    || message.contains("approving reviews are required")
                    || message.contains("must be made through the merge queue")
                    || message.contains("must use the merge queue")
                {
                    return Err(ureq::Error::Other(BranchRule.into()));
                }
            }
            return Err(ureq::Error::StatusCode(status));
        };
        assert!(until_ms > 0);
        assert!(matches!(status, 403 | 429));
        self.0.fetch_max(until_ms, Ordering::Relaxed);
        assert!(until_ms - at_ms <= HOUR_MS);
        Err(asked(until_ms - at_ms))
    }
}

pub fn agent() -> ureq::Agent {
    assert!(START.starts_with("https://github.com/login/"));
    assert!(VERIFY.starts_with("https://github.com/login/"));
    assert!(EXCHANGE.starts_with("https://github.com/login/"));
    assert_ne!(START, EXCHANGE);
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
        .max_redirects(0)
        .http_status_as_error(false)
        .middleware(quiet(now_ms))
        .user_agent("Symbiote CLI")
        .build();
    assert_eq!(config.max_redirects(), 0);
    assert!(!config.http_status_as_error());
    assert!(config.timeouts().global.is_some());
    ureq::Agent::new_with_config(config)
}

pub(super) fn failed(error: ureq::Error) -> anyhow::Error {
    assert!(!matches!(error, ureq::Error::StatusCode(..400)));
    let later = || RetryAt(Instant::now() + Duration::from_millis(QUIET_MS));
    match error {
        ureq::Error::StatusCode(401) => anyhow!("GitHub authorization revoked, {RECONNECT}"),
        ureq::Error::StatusCode(code @ (408 | 429 | 500..=599)) => {
            anyhow!("GitHub HTTP {code}").context(later())
        }
        ureq::Error::StatusCode(code) => anyhow!("GitHub HTTP {code}"),
        ureq::Error::Other(error) if error.is::<BranchRule>() => BranchRule.into(),
        ureq::Error::Other(error) => match error.downcast::<RetryAt>() {
            Ok(deadline) => anyhow!(Paused).context(*deadline),
            Err(_) => later().into(),
        },
        _ => anyhow!("GitHub transport failed").context(later()),
    }
}

pub(super) fn read<T: DeserializeOwned>(
    response: Result<Response<Body>, ureq::Error>,
) -> Result<T> {
    let mut response = response.map_err(failed)?;
    ensure!(response.status().is_success(), "unexpected GitHub response");
    response
        .body_mut()
        .with_config()
        .limit(RESPONSE_BYTES_MAX)
        .read_json()
        .map_err(|error| match &error {
            ureq::Error::Json(e) if e.is_io() || e.is_eof() => failed(error),
            _ => anyhow!("malformed or oversized GitHub response"),
        })
}

impl Api {
    fn post<T: DeserializeOwned>(&self, url: &str, form: &[(&str, &str)]) -> Result<Reply<T>> {
        assert!(matches!(url, START | EXCHANGE));
        assert!(form.first() == Some(&("client_id", CLIENT_ID)));
        if url == EXCHANGE {
            assert_eq!(form.len(), 3);
            assert_eq!(form[1].0, "grant_type");
            assert!(matches!(
                (form[1].1, form[2].0),
                (DEVICE_GRANT, "device_code") | ("refresh_token", "refresh_token")
            ));
        } else {
            assert_eq!(form.len(), 2);
            assert!(form[1] == ("scope", "offline_access"));
        }
        read(
            self.0
                .post(url)
                .header("Accept", "application/json")
                .send_form(form.iter().copied()),
        )
    }

    pub fn authorize(&self, prompt: impl FnOnce(&str, &str)) -> Result<(u64, Grant)> {
        let start = Instant::now();
        let device = match self.post::<Device>(
            START,
            &[("client_id", CLIENT_ID), ("scope", "offline_access")],
        )? {
            Reply::Ok(device) => device,
            Reply::Error { error } if error == "device_flow_disabled" => {
                return Err(failure(Failure::Disabled));
            }
            Reply::Error { .. } => bail!("GitHub refused device sign-in"),
        };
        ensure!(
            device.verification_uri == VERIFY
                && (1..=DEVICE_BYTES_MAX).contains(&device.device_code.len())
                && device.user_code.len() == CODE_BYTES
                && device
                    .user_code
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| if i == 4 {
                        b == b'-'
                    } else {
                        b.is_ascii_uppercase() || b.is_ascii_digit()
                    }),
            "invalid GitHub verification prompt"
        );
        let mut waiting = Waiting::new(device.expires_in, device.interval).map_err(failure)?;
        prompt(VERIFY, &device.user_code);
        for _ in 0..ATTEMPTS_MAX {
            let elapsed_secs = start.elapsed().as_secs();
            let wait = waiting.delay(elapsed_secs).map_err(failure)?;
            assert!(wait >= device.interval);
            assert!(elapsed_secs + wait < device.expires_in);
            std::thread::sleep(Duration::from_secs(wait));
            ensure!(
                start.elapsed().as_secs() < device.expires_in,
                "GitHub device code expired"
            );
            let issued = now()?;
            match self.post(
                EXCHANGE,
                &[
                    ("client_id", CLIENT_ID),
                    ("grant_type", DEVICE_GRANT),
                    ("device_code", &device.device_code),
                ],
            )? {
                Reply::Ok(grant) => return Ok((issued, grant)),
                Reply::Error { error } => waiting.advance(&error).map_err(failure)?,
            }
        }
        bail!("GitHub device attempt limit reached")
    }

    pub fn refresh(&self, token: &str) -> Result<Grant> {
        assert!(token.starts_with("ghr_"));
        match self.post(
            EXCHANGE,
            &[
                ("client_id", CLIENT_ID),
                ("grant_type", "refresh_token"),
                ("refresh_token", token),
            ],
        )? {
            Reply::Ok(grant) => Ok(grant),
            Reply::Error { .. } => Err(failure(Failure::Reauthorize)),
        }
    }

    pub fn identity(&self, token: &str) -> Result<Identity> {
        assert!(token.starts_with("ghu_"));
        let get = |url: &str| {
            assert!(url.starts_with("https://api.github.com/user"));
            self.0
                .get(url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/vnd.github+json")
                .call()
        };
        let user: User = read(get("https://api.github.com/user"))?;
        let apps: Installations =
            read(get("https://api.github.com/user/installations?per_page=1"))?;
        assert!(apps.installations.len() <= 1);
        let app = apps.installations.into_iter().next();
        ensure!(
            !user.login.is_empty()
                && user
                    .login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid GitHub account name"
        );
        ensure!(
            apps.total_count > 0,
            "sign-in succeeded, install the GitHub App to grant repository access"
        );
        Ok(Identity {
            login: user.login,
            installations: apps.total_count,
            settings: app.as_ref().map(|app| app.html_url.clone()),
            permissions: app.map(|app| app.permissions).unwrap_or_default(),
        })
    }
}
