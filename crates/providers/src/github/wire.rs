use super::{CLIENT_ID, RECONNECT, failure, now};
use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use symbiote_core::device::{Failure, Grant, Waiting};

const START: &str = "https://github.com/login/device/code";
const VERIFY: &str = "https://github.com/login/device";
const EXCHANGE: &str = "https://github.com/login/oauth/access_token";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const TIMEOUT_SECS: u64 = 20;
pub(super) const RESPONSE_BYTES_MAX: u64 = 2 * 1024 * 1024;
const DEVICE_BYTES_MAX: usize = 512;
const CODE_BYTES: usize = 9;
const ATTEMPTS_MAX: usize = 900;
const _: () = {
    assert!(CODE_BYTES == 2 * 4 + 1);
    assert!(CODE_BYTES < DEVICE_BYTES_MAX);
    assert!(DEVICE_BYTES_MAX < super::VAULT_BYTES_MAX);
    assert!(super::VAULT_BYTES_MAX as u64 <= RESPONSE_BYTES_MAX);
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

pub(super) fn read<T: DeserializeOwned>(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T> {
    let mut response = response.map_err(|error| match error {
        ureq::Error::StatusCode(401) => anyhow!("GitHub authorization revoked, {RECONNECT}"),
        ureq::Error::StatusCode(code) => anyhow!("GitHub HTTP {code}"),
        _ => anyhow!("GitHub transport failed"),
    })?;
    ensure!(response.status().is_success(), "unexpected GitHub response");
    response
        .body_mut()
        .with_config()
        .limit(RESPONSE_BYTES_MAX)
        .read_json()
        .map_err(|_| anyhow!("malformed or oversized GitHub response"))
}

impl Api {
    pub fn new() -> Self {
        assert!(START.starts_with("https://github.com/login/"));
        assert!(VERIFY.starts_with("https://github.com/login/"));
        assert!(EXCHANGE.starts_with("https://github.com/login/"));
        assert_ne!(START, EXCHANGE);
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
            .max_redirects(0)
            .user_agent("Symbiote CLI")
            .build();
        Self(ureq::Agent::new_with_config(config))
    }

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
