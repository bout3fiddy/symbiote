use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use symbiote_engine::{Repo, atomic, now_ms};

pub(super) const WORK: &[u8] = b"work";
pub(super) const SWITCH: &str = "v007";
const REVIEW: &str = "review-state.json";
const SERVICE: &str = "service.json";
const ENTRIES_MAX: usize = 4096;
const ATTENTION_RECORDS_MAX: u64 = 50;
const STATUS_BYTES_MAX: u64 = 128 * 1024;
const _: () = {
    assert!(!WORK.is_empty());
    assert!(SWITCH.len() == WORK.len());
    assert!(SWITCH.as_bytes()[0] != WORK[0]);
    assert!(STATUS_BYTES_MAX < u64::MAX);
    assert!(ENTRIES_MAX > 0);
    assert!(ATTENTION_RECORDS_MAX > 0);
};

pub(super) fn socket(home: &Path, repo: &Repo) -> PathBuf {
    assert!(home.is_absolute());
    assert!(repo.state_dir.is_absolute());
    let mut name = DefaultHasher::new();
    repo.state_dir.hash(&mut name);
    home.join(format!("notice-{:016x}.sock", name.finish()))
}

pub(super) fn listen(path: &Path) -> Result<UnixDatagram> {
    if path.try_exists()? {
        ensure!(is_ours(path), "invalid controller endpoint");
        std::fs::remove_file(path)?;
    }
    let signal = UnixDatagram::bind(path)?;
    assert!(is_ours(path));
    Ok(signal)
}

pub(super) fn tell(socket: &Path, word: &[u8]) -> Result<()> {
    assert_eq!(word.len(), WORK.len());
    let sender = UnixDatagram::unbound()?;
    sender.set_nonblocking(true)?;
    let sent = sender.send_to(word, socket)?;
    assert_eq!(sent, word.len());
    Ok(())
}

pub fn take_over(home: &Path, repo: &Repo) -> Result<()> {
    let last = read(repo, SERVICE)?.context("missing service notice")?;
    ensure!(
        last["handover"] == SWITCH,
        "incompatible running version, stop before restarting"
    );
    ensure!(repo.running()?, "no active controller");
    tell(&socket(home, repo), SWITCH.as_bytes())
}

pub fn notify(home: &Path, repo: &Repo) -> Result<()> {
    ensure!(repo.running()?, "no active controller");
    tell(&socket(home, repo), WORK)
}

pub fn notify_all(home: &Path) -> Result<()> {
    assert!(home.is_absolute());
    for entry in std::fs::read_dir(home)?.take(ENTRIES_MAX).flatten() {
        if is_ours(&entry.path()) {
            let _ = tell(&entry.path(), WORK);
        }
    }
    Ok(())
}

fn is_ours(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let is_notice = name.starts_with("notice-") && name.ends_with(".sock");
    let found = path.symlink_metadata();
    is_notice && found.is_ok_and(|found| found.file_type().is_socket())
}

pub fn status(repo: &Repo) -> Result<Value> {
    let mut value = read(repo, SERVICE)?.unwrap_or_default();
    if let Some(review) = read(repo, REVIEW)? {
        let id = review["id"].as_u64();
        if repo.deliveries()?.iter().any(|fix| fix.run == id) {
            value["review"] = review;
        }
    }
    Ok(value)
}

fn read(repo: &Repo, name: &str) -> Result<Option<Value>> {
    assert!(matches!(name, SERVICE | REVIEW));
    let file = match File::open(repo.state_dir.join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(STATUS_BYTES_MAX + 1).read_to_end(&mut bytes)?;
    assert!(bytes.len() as u64 <= STATUS_BYTES_MAX + 1);
    let is_whole = bytes.len() as u64 <= STATUS_BYTES_MAX;
    ensure!(is_whole, "oversized controller notice");
    let value: Value = serde_json::from_slice(&bytes)?;
    ensure!(value.is_object(), "invalid controller notice");
    Ok(Some(value))
}

fn write(repo: &Repo, name: &str, value: &Value) -> Result<()> {
    assert!(value["event"].is_string());
    assert!(value["since_ms"].is_u64());
    assert_eq!(value.get("id").is_some(), name == REVIEW);
    assert_eq!(value.get("pid").is_some(), name == SERVICE);
    let bytes = serde_json::to_vec(value)?;
    let is_whole = bytes.len() as u64 <= STATUS_BYTES_MAX;
    ensure!(is_whole, "oversized controller notice");
    atomic(&repo.state_dir, name, &bytes)
}

pub(super) fn reviewed(repo: &Repo, id: u64, event: &str) -> Result<()> {
    assert!(id > 0);
    assert!(!event.is_empty());
    let value = json!({"event":event,"id":id,"since_ms":now_ms()?});
    write(repo, REVIEW, &value)
}

pub(super) fn served(
    repo: &Repo,
    event: &str,
    wait_secs: u64,
    settings: &super::Settings,
) -> Result<Value> {
    assert!(!event.is_empty());
    assert!(event != "stopped" || wait_secs == 0);
    let attention = match repo.report(ATTENTION_RECORDS_MAX) {
        Ok(mut data) => data["attention"].take(),
        Err(_) => {
            eprintln!("Could not load controller attention items");
            json!([])
        }
    };
    let mut value = json!({
        "event": event,
        "since_ms": now_ms()?,
        "pid": std::process::id(),
        "handover": SWITCH,
        "wait_secs": wait_secs,
        "hunts_per_day": settings.hunts_per_day,
        "places": symbiote_engine::places()?,
        "attention": attention,
    });
    if let Some(limit) = settings.usd_per_day {
        value["usd_per_day"] = json!(limit);
    }
    write(repo, SERVICE, &value)?;
    Ok(value)
}
