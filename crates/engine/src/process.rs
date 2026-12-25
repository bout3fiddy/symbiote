use anyhow::{Context, Result, ensure};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(5);

pub fn guarded(cmd: &mut Command) -> &mut Command {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let kept = absolute(&path);
    if kept != path && !cmd.get_envs().any(|(name, _)| name == "PATH") {
        cmd.env("PATH", kept);
    }
    cmd.env_remove("BOUNDLESS_API_KEY")
}

pub fn absolute(path: &OsStr) -> OsString {
    let kept = std::env::split_paths(path).filter(|dir| dir.is_absolute());
    let kept = std::env::join_paths(kept).expect("folders of a search path");
    assert!(kept.len() <= path.len());
    assert!(kept.is_empty() || std::env::split_paths(&kept).all(|dir| dir.is_absolute()));
    kept
}

pub fn untrusted(cmd: &mut Command) -> &mut Command {
    guarded(cmd)
        .env_remove("BOAT_API_KEY")
        .env_remove("BOAT_PRIVATE_KEY")
        .env_remove("E2B_API_KEY")
        .env_remove("E2B_ACCESS_TOKEN")
}

pub fn run(cmd: &mut Command, input: Vec<u8>, limit: usize, seconds: u64) -> Result<Vec<u8>> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(seconds))
        .context("subprocess deadline overflow")?;
    let read_limit = u64::try_from(limit)?
        .checked_add(1)
        .context("output limit overflow")?;
    let mut child = guarded(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start {program}"))?;
    let mut stdin = child.stdin.take().context("missing stdin")?;
    let stdout = child.stdout.take().context("missing stdout")?;
    let (writer, written) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = writer.send(stdin.write_all(&input));
    });
    let (reader, output) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = vec![];
        let result = stdout.take(read_limit).read_to_end(&mut bytes);
        let _ = reader.send(result.map(|count| (count, bytes)));
    });
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let result = (|| -> Result<Vec<u8>> {
        let (count, bytes) = output
            .recv_timeout(remaining())
            .context("stdout timed out")??;
        assert_eq!(count, bytes.len());
        assert!(count as u64 <= read_limit);
        ensure!(
            bytes.len() <= limit,
            "{program} output exceeded {limit} bytes"
        );
        written
            .recv_timeout(remaining())
            .context("stdin timed out")??;
        let mut pause = Duration::from_micros(100);
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "{program} exited with {status}");
                return Ok(bytes);
            }
            ensure!(!remaining().is_zero(), "{program} timed out");
            thread::sleep(pause.min(remaining()));
            pause = (pause * 2).min(EXIT_POLL_INTERVAL);
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result.with_context(|| format!("{program} failed"))
}
