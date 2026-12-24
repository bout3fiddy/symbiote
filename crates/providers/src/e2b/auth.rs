use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use symbiote_engine::{bounded, now_ms, process};

const CONFIG_BYTES_MAX: usize = 64 * 1024;
const TOKEN_BYTES_MAX: usize = 8192;
const HOST_BYTES_MAX: usize = 253;
const PROJECT_BYTES_MAX: usize = 128;
const REFRESH_MARGIN_SECS: u64 = 60;
const REFRESH_OUTPUT_MAX: usize = 64 * 1024;
const REFRESH_TIMEOUT_SECS: u64 = 20;
const DEFAULT_DOMAIN: &str = "e2b.app";

const _: () = {
    assert!(CONFIG_BYTES_MAX > TOKEN_BYTES_MAX);
    assert!(HOST_BYTES_MAX > 0);
    assert!(PROJECT_BYTES_MAX > 0);
    assert!(REFRESH_MARGIN_SECS > 0);
    assert!(REFRESH_MARGIN_SECS <= 60);
    assert!(REFRESH_TIMEOUT_SECS > 0);
};

#[derive(Clone)]
pub(super) enum Auth {
    ApiKey(String),
    Bearer { token: String, team_id: String },
}

#[derive(Clone)]
pub(super) struct Credentials {
    pub(super) auth: Auth,
    pub(super) domain: String,
}

#[derive(Deserialize)]
struct CliConfig {
    tokens: CliTokens,
    #[serde(rename = "projectId")]
    project_id: String,
    #[serde(rename = "projectDomain")]
    project_domain: Option<String>,
}

#[derive(Deserialize)]
struct CliTokens {
    access_token: String,
}

#[derive(Deserialize)]
struct JwtClaims {
    exp: u64,
}

pub(super) fn load() -> Result<Credentials> {
    if let Ok(key) = std::env::var("E2B_API_KEY")
        && !key.is_empty()
    {
        validate_secret(&key, "E2B_API_KEY")?;
        let domain = match std::env::var("E2B_DOMAIN") {
            Ok(value) if !value.is_empty() => value,
            _ => DEFAULT_DOMAIN.to_owned(),
        };
        validate_domain(&domain)?;
        assert!(!domain.is_empty());
        return Ok(Credentials {
            auth: Auth::ApiKey(key),
            domain,
        });
    }
    let path = cli_config_path()?;
    let config = read_cli_config(&path)?;
    let now_secs = now_ms()? / 1000;
    if token_expiring(&config.tokens.access_token, now_secs) {
        refresh_cli_session()?;
        let fresh = read_cli_config(&path)?;
        ensure!(
            !token_expiring(&fresh.tokens.access_token, now_ms()? / 1000),
            "E2B session expired, run e2b auth login"
        );
        return from_cli_config(fresh);
    }
    from_cli_config(config)
}

fn cli_config_path() -> Result<PathBuf> {
    let home = std::env::var("HOME").context("missing HOME for E2B config")?;
    ensure!(!home.is_empty(), "empty HOME for E2B config");
    let path = PathBuf::from(home).join(".e2b").join("config.json");
    assert!(path.ends_with(".e2b/config.json"));
    Ok(path)
}

fn read_cli_config(path: &Path) -> Result<CliConfig> {
    ensure!(path.is_file(), "E2B login missing, run e2b auth login");
    let raw = bounded(path, CONFIG_BYTES_MAX).context("cannot read E2B config")?;
    assert!(raw.len() <= CONFIG_BYTES_MAX);
    serde_json::from_slice(&raw).context("invalid E2B config")
}

fn from_cli_config(config: CliConfig) -> Result<Credentials> {
    validate_secret(&config.tokens.access_token, "E2B access token")?;
    ensure!(
        (1..=PROJECT_BYTES_MAX).contains(&config.project_id.len())
            && config
                .project_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid E2B project id"
    );
    let domain = config
        .project_domain
        .unwrap_or_else(|| DEFAULT_DOMAIN.to_owned());
    validate_domain(&domain)?;
    assert!(!config.project_id.is_empty());
    assert!(!domain.is_empty());
    Ok(Credentials {
        auth: Auth::Bearer {
            token: config.tokens.access_token,
            team_id: config.project_id,
        },
        domain,
    })
}

fn refresh_cli_session() -> Result<()> {
    let output = process::run(
        Command::new("e2b").args(["sandbox", "ls"]),
        vec![],
        REFRESH_OUTPUT_MAX,
        REFRESH_TIMEOUT_SECS,
    )
    .context("cannot refresh E2B session, run e2b auth login")?;
    assert!(output.len() <= REFRESH_OUTPUT_MAX);
    Ok(())
}

fn validate_secret(value: &str, label: &str) -> Result<()> {
    ensure!(
        (1..=TOKEN_BYTES_MAX).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()),
        "invalid {label}"
    );
    assert!(!value.is_empty());
    Ok(())
}

pub(super) fn validate_domain(domain: &str) -> Result<()> {
    ensure!(
        (1..=HOST_BYTES_MAX).contains(&domain.len())
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && domain
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')),
        "invalid E2B domain"
    );
    assert!(!domain.contains('/'));
    Ok(())
}

fn token_expiring(token: &str, now_secs: u64) -> bool {
    assert!(now_secs > 0);
    let mut parts = token.split('.');
    let Some(_) = parts.next() else {
        return true;
    };
    let Some(payload) = parts.next() else {
        return true;
    };
    if parts.next().is_none() || parts.next().is_some() {
        return true;
    }
    let Some(bytes) = decode_base64url(payload) else {
        return true;
    };
    let Ok(claims) = serde_json::from_slice::<JwtClaims>(&bytes) else {
        return true;
    };
    assert!(!payload.is_empty());
    now_secs.saturating_add(REFRESH_MARGIN_SECS) >= claims.exp
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    if input.is_empty() || input.len() > TOKEN_BYTES_MAX {
        return None;
    }
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    assert!(out.len() <= input.len());
    assert!(bits < 8);
    Some(out)
}
