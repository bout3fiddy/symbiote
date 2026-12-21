use anyhow::{Context, Result, ensure};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub fn run(cmd: &mut Command, input: Vec<u8>, limit: usize, seconds: u64) -> Result<Vec<u8>> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut child = cmd
        .env_remove("BOUNDLESS_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start {program}"))?;
    let mut stdin = child.stdin.take().context("missing stdin")?;
    let stdout = child.stdout.take().context("missing stdout")?;
    let (writer, written) = mpsc::channel();
    thread::spawn(move || {
        let _ = writer.send(stdin.write_all(&input));
    });
    let (reader, output) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = vec![];
        let result = stdout.take(limit as u64 + 1).read_to_end(&mut bytes);
        let _ = reader.send(result.map(|_| bytes));
    });
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let result = (|| -> Result<Vec<u8>> {
        let bytes = output
            .recv_timeout(remaining())
            .context("stdout timed out")??;
        ensure!(
            bytes.len() <= limit,
            "{program} output exceeded {limit} bytes"
        );
        written
            .recv_timeout(remaining())
            .context("stdin timed out")??;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "{program} exited with {status}");
                return Ok(bytes);
            }
            ensure!(!remaining().is_zero(), "{program} timed out");
            thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result.with_context(|| format!("{program} failed"))
}
