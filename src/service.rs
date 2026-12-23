use super::{Attach, DAY_SECS, STOP, day, describe, report};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use symbiote_core::Outcome;
use symbiote_core::schedule::{Backoff, DELIVERY_WAIT_SECS, DeliveryCheck, REMOTE_WAKE_SECS};
use symbiote_engine::{Controller, Options, Repo, atomic, now_ms, storage_home};
use symbiote_providers::github::Github;
use symbiote_providers::{budget, factory, github::Access, sandbox};
mod batch;
mod delivery;
use delivery::Login;

const REVIEW: &str = "review-state.json";
const SERVICE: &str = "service.json";
const ATTENTION_RECORDS_MAX: u64 = 50;
const WORK: &[u8] = b"work";
const STOP_MESSAGE: &[u8] = b"stop";
const SIGNAL_BYTES_MAX: usize = 4;
const SIGNALS_PER_TICK_MAX: usize = 64;
const STATUS_BYTES_MAX: u64 = 128 * 1024;

const _: () = {
    assert!(SIGNALS_PER_TICK_MAX > 0);
    assert!(WORK.len() <= SIGNAL_BYTES_MAX);
    assert!(STOP_MESSAGE.len() <= SIGNAL_BYTES_MAX);
    assert!(STATUS_BYTES_MAX < u64::MAX);
    assert!(ATTENTION_RECORDS_MAX <= super::RECORDS_MAX);
};

struct Watch {
    signal: UnixDatagram,
    access: Login,
    failed_baseline_head: Option<String>,
    last_delivery_check: Option<(DeliveryCheck, Instant)>,
    last_sync: Option<Instant>,
}

fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

fn socket(repo: &Repo) -> Result<std::path::PathBuf> {
    let mut name = DefaultHasher::new();
    repo.state_dir.hash(&mut name);
    Ok(storage_home()?.join(format!("notice-{:016x}.sock", name.finish())))
}

pub fn notify(repo: &Repo) -> Result<()> {
    ensure!(repo.running()?, "no active controller");
    let sender = UnixDatagram::unbound()?;
    sender.set_nonblocking(true)?;
    let sent = sender.send_to(WORK, socket(repo)?)?;
    assert_eq!(sent, WORK.len());
    Ok(())
}

fn read_notice(repo: &Repo, name: &str) -> Result<Option<Value>> {
    use std::io::Read;
    assert!(matches!(name, SERVICE | REVIEW));
    let file = match std::fs::File::open(repo.state_dir.join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(STATUS_BYTES_MAX + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= STATUS_BYTES_MAX,
        "oversized controller notice"
    );
    assert!(bytes.len() as u64 <= STATUS_BYTES_MAX + 1);
    let value: Value = serde_json::from_slice(&bytes)?;
    ensure!(value.is_object(), "invalid controller notice");
    Ok(Some(value))
}

pub fn status(repo: &Repo) -> Result<Value> {
    let mut value = read_notice(repo, SERVICE)?.unwrap_or_default();
    if let Some(review) = read_notice(repo, REVIEW)?
        && repo
            .state()?
            .deliveries()
            .any(|job| Some(job.id) == review["id"].as_u64())
    {
        value["review"] = review;
    }
    Ok(value)
}

fn write_notice(repo: &Repo, name: &str, value: &Value) -> Result<()> {
    assert!(matches!(name, SERVICE | REVIEW));
    assert!(value["event"].is_string());
    assert!(value["since_ms"].is_u64());
    assert_eq!(value.get("id").is_some(), name == REVIEW);
    assert_eq!(value.get("pid").is_some(), name == SERVICE);
    let bytes = serde_json::to_vec(value)?;
    ensure!(
        bytes.len() as u64 <= STATUS_BYTES_MAX,
        "oversized controller notice"
    );
    atomic(&repo.state_dir, name, &bytes)
}

fn mark(repo: &Repo, event: &str, delay: u64, json: bool) -> Result<()> {
    assert!(!event.is_empty());
    assert!(event != "stopped" || delay == 0);
    let attention = match repo.report(ATTENTION_RECORDS_MAX) {
        Ok(mut data) => data["attention"].take(),
        Err(_) => {
            eprintln!("Could not load controller attention items");
            json!([])
        }
    };
    let value = json!({
        "event": event,
        "since_ms": now_ms()?,
        "pid": std::process::id(),
        "wait_secs": delay,
        "attention": attention,
    });
    write_notice(repo, SERVICE, &value)?;
    report(value, json);
    Ok(())
}

pub fn run(repo: &Repo, args: &Attach, json: bool) -> Result<()> {
    assert!(!args.dry_run);
    assert!(args.agent.is_none());
    assert!(!args.auto_land);
    std::fs::create_dir_all(storage_home()?)?;
    let socket_path = socket(repo)?;
    if socket_path.try_exists()? {
        use std::os::unix::fs::FileTypeExt;
        ensure!(
            socket_path.symlink_metadata()?.file_type().is_socket(),
            "invalid controller endpoint"
        );
        std::fs::remove_file(&socket_path)?;
    }
    let mut watch = Watch {
        signal: UnixDatagram::bind(&socket_path)?,
        access: Login::default(),
        failed_baseline_head: None,
        last_delivery_check: None,
        last_sync: None,
    };
    let wake = socket_path.clone();
    ctrlc::set_handler(move || {
        STOP.store(true, Ordering::Relaxed);
        if let Ok(sender) = UnixDatagram::unbound()
            && sender.set_nonblocking(true).is_ok()
        {
            let _ = sender.send_to(STOP_MESSAGE, &wake);
        }
    })?;

    let mut backoff = Backoff::default();
    let closed = repo.recover_workers()?;
    if !closed.is_empty() {
        report(
            json!({"event":"interrupted_workers_closed","ids":closed}),
            json,
        );
    }

    while !stopped() {
        watch.drain_signals()?;
        let (reason, delay) = match batch::run(repo, args, json, &mut watch) {
            Ok(next) => next,
            Err(error) if args.once => return Err(error),
            Err(error) => {
                repo.recover_workers()?;
                (failure_reason(&error), 1)
            }
        };
        let retry = delay == 1 && !matches!(reason, "complete" | "provider_budget");
        let delay = backoff.delay(retry, delay);
        mark(repo, reason, delay, json)?;
        if args.once || stopped() {
            break;
        }
        if delay > 0 {
            let wait = Some(Duration::from_secs(delay));
            watch.signal.set_read_timeout(wait)?;
            watch.receive()?;
        }
    }
    std::fs::remove_file(socket_path)?;
    mark(repo, "stopped", 0, json)
}

fn failure_reason(error: &anyhow::Error) -> &'static str {
    if let Some(failure) = error.downcast_ref::<sandbox::Unavailable>() {
        failure.event()
    } else if format!("{error:#}").contains("GitHub") {
        "github_attention"
    } else {
        "controller_error"
    }
}

impl Watch {
    fn drain_signals(&mut self) -> Result<()> {
        self.signal.set_nonblocking(true)?;
        for _ in 0..SIGNALS_PER_TICK_MAX {
            if !self.receive()? {
                break;
            }
        }
        self.signal.set_nonblocking(false)?;
        Ok(())
    }

    fn receive(&mut self) -> Result<bool> {
        use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
        let mut bytes = [0u8; SIGNAL_BYTES_MAX + 1];
        match self.signal.recv(&mut bytes) {
            Ok(n) => {
                if &bytes[..n] == WORK {
                    self.access.resume();
                    self.failed_baseline_head = None;
                    self.last_delivery_check = None;
                    self.last_sync = None;
                }
                Ok(true)
            }
            Err(error) if matches!(error.kind(), WouldBlock | TimedOut | Interrupted) => Ok(false),
            Err(error) => Err(error).context("controller wait failed"),
        }
    }
}
