use anyhow::{Context, Result, ensure};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionbio};
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(5);
const CHUNK_BYTES: usize = 16 * 1024;
pub const MODEL_KEY: &str = "BOUNDLESS_API_KEY";
pub const TIMED_OUT: i32 = 124;
pub const KILLED: i32 = 137;
const _: () = assert!(TIMED_OUT < KILLED);

const TOOLS: [&str; 5] = ["git", "tar", "cp", "bash", "gzip"];

fn locate(index: usize, refresh: bool) -> Result<&'static Path> {
    static PATHS: [OnceLock<Vec<PathBuf>>; TOOLS.len()] = [const { OnceLock::new() }; TOOLS.len()];
    static FOUND: [AtomicUsize; TOOLS.len()] =
        [const { AtomicUsize::new(usize::MAX) }; TOOLS.len()];
    let name = TOOLS[index];
    let paths = PATHS[index].get_or_init(|| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path).filter(|dir| dir.is_absolute());
        dirs.map(|dir| dir.join(name)).collect()
    });
    let found = &FOUND[index];
    if !refresh && let Some(path) = paths.get(found.load(Ordering::Relaxed)) {
        return Ok(path);
    }
    let executable = |path: &PathBuf| {
        path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    };
    let position = paths.iter().position(executable);
    found.store(position.unwrap_or(usize::MAX), Ordering::Relaxed);
    let path = &paths[position.with_context(|| format!("no {name} in PATH"))?];
    assert!(path.is_absolute());
    assert_eq!(path.file_name(), Some(OsStr::new(name)));
    Ok(path)
}

fn start(cmd: &mut Command) -> std::io::Result<Child> {
    let child = guarded(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    assert!(child.stdin.is_some());
    assert!(child.stdout.is_some());
    assert!(child.stderr.is_none());
    Ok(child)
}

pub trait Launch {
    fn program(&self) -> &OsStr;
    fn spawn_once(self) -> Result<Child>;
}

impl Launch for &mut Command {
    fn program(&self) -> &OsStr {
        self.get_program()
    }

    fn spawn_once(self) -> Result<Child> {
        Ok(start(self)?)
    }
}

struct Tool<'a, F> {
    name: &'a str,
    configure: F,
}

pub fn tool(name: &str, configure: impl Fn(&mut Command) -> &mut Command) -> impl Launch {
    Tool { name, configure }
}

impl<F: Fn(&mut Command) -> &mut Command> Launch for Tool<'_, F> {
    fn program(&self) -> &OsStr {
        self.name.as_ref()
    }

    fn spawn_once(self) -> Result<Child> {
        let name = self.name;
        let launch = |path: &Path| {
            assert!(path.is_absolute());
            let mut cmd = Command::new(path);
            let cmd = (self.configure)(cmd.arg0(name));
            assert_eq!(cmd.get_program(), path);
            start(cmd)
        };
        let Some(index) = TOOLS.iter().position(|tool| *tool == name) else {
            ensure!(Path::new(name).is_absolute(), "no program for {name}");
            return Ok(launch(Path::new(name))?);
        };
        let path = locate(index, false)?;
        match launch(path) {
            Err(error) if error.kind() == ErrorKind::NotFound && !path.try_exists()? => {
                let next = locate(index, true)?;
                assert_eq!(next.file_name(), path.file_name());
                Ok(launch(next)?)
            }
            result => Ok(result?),
        }
    }
}

pub fn guarded(cmd: &mut Command) -> &mut Command {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = path.as_encoded_bytes().split(|b| *b == b':');
    if !dirs.all(|dir| dir.starts_with(b"/")) && !cmd.get_envs().any(|(name, _)| name == "PATH") {
        let kept = absolute(&path);
        if kept != path {
            cmd.env("PATH", kept);
        }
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
    if cfg!(target_os = "macos") {
        let Ok(raw) = pid.parse::<u32>() else {
            return false;
        };
        let Ok(raw) = i32::try_from(raw) else {
            return true;
        };
        let Some(pid) = rustix::process::Pid::from_raw(raw) else {
            return false;
        };
        return rustix::process::test_kill_process(pid) == Err(Errno::SRCH);
    }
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
    fn keep(&mut self, data: &[u8], [head, tail]: [usize; 2]) {
        let room = (head - self.head.len()).min(data.len());
        self.head.extend_from_slice(&data[..room]);
        if tail > 0 {
            self.tail.extend_from_slice(&data[room..]);
            if self.tail.len() > tail.saturating_mul(2) {
                self.tail.drain(..self.tail.len() - tail);
            }
        }
        self.size = self.size.saturating_add(data.len());
        assert!(self.head.len() <= head);
        assert!(self.head.len() + self.tail.len() <= self.size);
    }
}

fn ready(
    stdout: &std::process::ChildStdout,
    stdin: Option<&std::process::ChildStdin>,
    eof: bool,
    deadline: Instant,
) -> Result<(bool, bool)> {
    assert!(!eof || stdin.is_some());
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !left.is_zero(),
            "{} timed out",
            if eof { "stdin" } else { "stdout" }
        );
        let timeout = Timespec::try_from(left.min(Duration::from_secs(3600)))?;
        let read = PollFd::new(stdout, PollFlags::IN);
        let write = stdin.map(|pipe| PollFd::new(pipe, PollFlags::OUT));
        let mut fds = [read.clone(), write.unwrap_or(read)];
        let active = usize::from(eof)..=usize::from(stdin.is_some());
        match poll(&mut fds[active], Some(&timeout)) {
            Ok(0) | Err(Errno::INTR) => continue,
            result => result?,
        };
        let reading = !fds[0].revents().is_empty();
        let writing = !fds[1].revents().is_empty();
        assert!(reading || writing);
        assert!(!reading || !eof);
        assert!(!writing || stdin.is_some());
        return Ok((reading, writing));
    }
}

fn exchange(
    child: &mut Child,
    mut input: &[u8],
    kept: [usize; 2],
    deadline: Instant,
) -> Result<Ran> {
    let mut stdout = child.stdout.take().context("missing stdout")?;
    let mut stdin = child.stdin.take().filter(|_| !input.is_empty());
    ioctl_fionbio(&stdout, true)?;
    if let Some(pipe) = &stdin {
        ioctl_fionbio(pipe, true)?;
    }
    let mut ran = Ran {
        code: 0,
        head: vec![],
        tail: vec![],
        size: 0,
    };
    let mut chunk = [0; CHUNK_BYTES];
    let mut eof = false;
    let mut written = Ok(());
    let retry =
        |e: &std::io::Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted);
    while !eof || stdin.is_some() {
        let (reading, writing) = ready(&stdout, stdin.as_ref(), eof, deadline)?;
        if reading {
            match stdout.read(&mut chunk) {
                Ok(0) => eof = true,
                Ok(n) => ran.keep(&chunk[..n], kept),
                Err(e) if retry(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if writing {
            let pipe = stdin.as_mut().expect("polled stdin");
            match pipe.write(input) {
                Ok(0) => written = Err(ErrorKind::WriteZero.into()),
                Ok(n) => input = &input[n..],
                Err(e) if retry(&e) => {}
                Err(e) => written = Err(e),
            }
            if input.is_empty() || written.is_err() {
                stdin = None;
            }
        }
    }
    written?;
    assert!(input.is_empty());
    ran.tail.drain(..ran.tail.len().saturating_sub(kept[1]));
    assert!(ran.tail.len() <= kept[1]);
    Ok(ran)
}

pub fn run(cmd: impl Launch, input: Vec<u8>, limit: usize, seconds: u64) -> Result<Vec<u8>> {
    let program = cmd.program().to_string_lossy().into_owned();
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

pub fn ended(cmd: impl Launch, input: Vec<u8>, kept: [usize; 2], seconds: u64) -> Result<Ran> {
    let program = cmd.program().to_string_lossy().into_owned();
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(seconds))
        .context("subprocess deadline overflow")?;
    let mut child = cmd
        .spawn_once()
        .with_context(|| format!("cannot start {program}"))?;
    let result = (|| -> Result<Ran> {
        let mut ran = exchange(&mut child, &input, kept, deadline)?;
        let remaining = || deadline.saturating_duration_since(Instant::now());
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
