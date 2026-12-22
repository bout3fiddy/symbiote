use anyhow::Result;
use clap::Subcommand;
use serde_json::json;
use std::io::IsTerminal;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
#[cfg(unix)]
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::Command;
use symbiote_providers::github::{self, Mode};

const NOTICE_ENTRIES_MAX: usize = 4096;
const OPEN_SECS: u64 = 5;
const OUTPUT_BYTES: usize = 1024;

#[cfg(unix)]
fn wake_controllers() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(home.join(".symbiote")) else {
        return;
    };
    let Ok(sender) = UnixDatagram::unbound() else {
        return;
    };
    if sender.set_nonblocking(true).is_err() {
        return;
    }
    for entry in entries.take(NOTICE_ENTRIES_MAX).flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with("notice-")
            && name.ends_with(".sock")
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_socket())
        {
            let _ = sender.send_to(b"work", &path);
        }
    }
}

#[cfg(not(unix))]
fn wake_controllers() {}

#[derive(Subcommand)]
pub enum Provider {
    #[command(about = "Authorize the GitHub App on this device")]
    Github {
        #[arg(
            long, conflicts_with_all = ["forget","reauthorize"],
            help = "Check access without starting a sign-in"
        )]
        status: bool,
        #[arg(
            long,
            conflicts_with = "forget",
            help = "Sign in again or switch accounts"
        )]
        reauthorize: bool,
        #[arg(long, help = "Remove local credentials without revoking GitHub access")]
        forget: bool,
        #[arg(long, help = "Show GitHub's verification URL without opening it")]
        no_browser: bool,
    },
}

pub fn run(provider: Provider, json: bool) -> Result<()> {
    let Provider::Github {
        status,
        reauthorize,
        forget,
        no_browser,
    } = provider;
    assert!(!(status && reauthorize));
    assert!(!(forget && status));
    assert!(!(forget && reauthorize));
    let mode = if forget {
        Mode::Forget
    } else if status {
        Mode::Status
    } else if reauthorize {
        Mode::Reauthorize
    } else {
        Mode::Connect
    };
    let identity = github::connect(mode, |url, code| {
        assert!(matches!(mode, Mode::Connect | Mode::Reauthorize));
        eprintln!("Enter {code} at {url} to authorize Symbiote.");
        if !no_browser && !json && std::io::stderr().is_terminal() {
            let open = if cfg!(target_os = "macos") {
                "/usr/bin/open"
            } else {
                "/usr/bin/xdg-open"
            };
            let _ = symbiote_engine::process::run(
                Command::new(open)
                    .arg(url)
                    .env_remove("BOAT_API_KEY")
                    .env_remove("BOAT_PRIVATE_KEY"),
                vec![],
                OUTPUT_BYTES,
                OPEN_SECS,
            );
        }
    })?;
    assert!(!forget || identity.is_none());
    if mode != Mode::Status {
        wake_controllers();
    }
    if json {
        println!(
            "{}",
            json!({"connected":identity.is_some(),"github":identity})
        );
    } else if let Some(user) = identity {
        println!("Connected to GitHub as @{}.", user.login);
    } else if forget {
        println!("Local GitHub credentials removed.");
    } else {
        println!("Not connected. Run symbiote connect github.");
    }
    Ok(())
}
