use anyhow::{Context, Result, ensure};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(5);
const CHUNK_BYTES: usize = 16 * 1024;
pub const MODEL_KEY: &str = "BOUNDLESS_API_KEY";
pub const TIMED_OUT: i32 = 124;
pub const KILLED: i32 = 137;
const _: () = assert!(TIMED_OUT < KILLED);

pub fn guarded(cmd: &mut Command) -> &mut Command {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let kept = absolute(&path);
    if kept != path && !cmd.get_envs().any(|(name, _)| name == "PATH") {
        cmd.env("PATH", kept);
    }
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with(MODEL_KEY) {
            cmd.env_remove(name);
        }
    }
    cmd
}

pub fn absolute(path: &OsStr) -> OsString {
    let kept = std::env::split_paths(path).filter(|dir| dir.is_absolute());
    let kept = std::env::join_paths(kept).expect("folders of a search path");
    assert!(kept.len() <= path.len());
    assert!(kept.is_empty() || std::env::split_paths(&kept).all(|dir| dir.is_absolute()));
    kept
}

pub fn is_gone(pid: &str) -> bool {
    let processes = Path::new("/proc");
    let is_known = processes.join("self").exists() && pid.parse::<u32>().is_ok();
    assert!(!is_known || processes.join(std::process::id().to_string()).exists());
    is_known && !processes.join(pid).exists()
}

pub struct Ran {
    pub code: i32,
    pub head: Vec<u8>,
    pub tail: Vec<u8>,
    pub size: usize,
}

impl Ran {
    fn read(stream: &mut impl Read, [head_max, tail_max]: [usize; 2]) -> std::io::Result<Self> {
        let mut ran = Self {
            code: 0,
            head: vec![],
            tail: vec![],
            size: 0,
        };
        let mut chunk = [0; CHUNK_BYTES];
        loop {
            let count = stream.read(&mut chunk)?;
            if count == 0 {
                break;
            }
            let room = (head_max - ran.head.len()).min(count);
            ran.head.extend(&chunk[..room]);
            ran.tail.extend(&chunk[room..count]);
            if ran.tail.len() > 2 * tail_max {
                ran.tail.drain(..ran.tail.len() - tail_max);
            }
            ran.size = ran.size.saturating_add(count);
            assert!(ran.head.len() <= head_max);
        }
        ran.tail.drain(..ran.tail.len().saturating_sub(tail_max));
        assert!(ran.head.len() + ran.tail.len() <= ran.size);
        Ok(ran)
    }
}

pub fn run(cmd: &mut Command, input: Vec<u8>, limit: usize, seconds: u64) -> Result<Vec<u8>> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let ran = ended(cmd, input, [limit, 0], seconds)?;
    let failed = || format!("{program} failed");
    let is_fit = || -> Result<()> {
        ensure!(ran.size <= limit, "{program} output exceeded {limit} bytes");
        ensure!(ran.code == 0, "{program} exited with status {}", ran.code);
        Ok(())
    };
    is_fit().with_context(failed)?;
    assert_eq!(ran.head.len(), ran.size);
    assert!(ran.tail.is_empty());
    Ok(ran.head)
}

pub fn ended(cmd: &mut Command, input: Vec<u8>, kept: [usize; 2], seconds: u64) -> Result<Ran> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(seconds))
        .context("subprocess deadline overflow")?;
    let mut child = guarded(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start {program}"))?;
    let mut stdin = child.stdin.take().context("missing stdin")?;
    let mut stdout = child.stdout.take().context("missing stdout")?;
    let (writer, written) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = writer.send(stdin.write_all(&input));
    });
    let (reader, output) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = reader.send(Ran::read(&mut stdout, kept));
    });
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let result = (|| -> Result<Ran> {
        let mut ran = output
            .recv_timeout(remaining())
            .context("stdout timed out")??;
        assert!(ran.head.len() <= kept[0]);
        assert!(ran.tail.len() <= kept[1]);
        written
            .recv_timeout(remaining())
            .context("stdin timed out")??;
        let mut pause = Duration::from_micros(100);
        loop {
            if let Some(status) = child.try_wait()? {
                ran.code = status.code().unwrap_or(KILLED);
                return Ok(ran);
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
