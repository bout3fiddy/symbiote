use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Stdio};
use std::thread;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(100);
const BEAT: Duration = Duration::from_millis(50);
const BEATS_MAX: usize = 400;
const LINES_MAX: usize = 64;
const ANSWER_BYTES_MAX: u64 = 4 * 1024 * 1024;

macro_rules! web {
    ($($name:literal)*) => {
        [$(($name, include_str!(concat!("../../../app/web/", $name)))),*]
    };
}
pub(super) use web;

pub(super) struct App {
    child: Child,
    address: String,
    project: String,
}

impl App {
    pub(super) fn open(repo: &Repo) -> Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        let command = command.args(["app", "--json", "--port", "0"]);
        let command = command.arg(&repo.root).stdout(Stdio::piped());
        let home = repo.root.join(".git");
        let mut child = command.env("SYMBIOTE_HOME", home).spawn()?;
        let said = child.stdout.take().context("no output")?;
        let mut app = Self {
            child,
            address: String::new(),
            project: String::new(),
        };
        let mut line = String::new();
        BufReader::new(said).read_line(&mut line)?;
        let said: Value = serde_json::from_str(&line)?;
        let url = said["url"].as_str().context("no address")?;
        app.address = url.trim_start_matches("http://").to_owned();
        let projects = app.ask("projects")?;
        app.project = projects[0].as_str().context("no project")?.to_owned();
        assert!(!app.address.is_empty());
        assert!(!app.project.is_empty());
        Ok(app)
    }

    fn open_path(&self, path: &str, more: &str) -> Result<TcpStream> {
        assert!(path.starts_with('/'));
        assert!(more.is_empty() || more.ends_with("\r\n"));
        let address = &self.address;
        let mut stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {address}\r\n{more}\r\n"
        )?;
        Ok(stream)
    }

    pub(super) fn news(&self) -> Result<Vec<String>> {
        let lines = BufReader::new(self.open_path("/api/live", "")?).lines();
        let mut heard = lines.take(LINES_MAX).map_while(Result::ok);
        let found = heard.find_map(|line| Some(line.strip_prefix("data: ")?.to_owned()));
        let parts = found.context("no news")?;
        let parts: Vec<String> = parts.split(' ').map(str::to_owned).collect();
        assert_eq!(parts[0], self.project);
        assert!(parts.len() > 1);
        Ok(parts)
    }

    pub(super) fn take(&self, what: &str, more: &str) -> Result<(String, Vec<u8>)> {
        assert!(!what.is_empty());
        let sign = if what.contains('?') { '&' } else { '?' };
        let project = &self.project;
        self.get(&format!("/api/{what}{sign}project={project}"), more)
    }

    pub(super) fn get(&self, path: &str, more: &str) -> Result<(String, Vec<u8>)> {
        let stream = self.open_path(path, more)?;
        let mut reply = Vec::new();
        stream.take(ANSWER_BYTES_MAX).read_to_end(&mut reply)?;
        let cut = reply.windows(4).position(|end| end == b"\r\n\r\n");
        let body = reply.split_off(cut.context("half an answer")? + 4);
        Ok((String::from_utf8(reply)?, body))
    }

    pub(super) fn ask(&self, what: &str) -> Result<Value> {
        let (head, body) = self.take(what, "")?;
        ensure!(head.starts_with("HTTP/1.1 200 "), "{what}: {head}");
        assert!(!body.is_empty());
        assert!(!head.contains("Content-Encoding"));
        Ok(serde_json::from_slice(&body)?)
    }

    pub(super) fn sheet(&self, is_it: impl Fn(&Value) -> bool) -> Result<Value> {
        self.until("yard?lean=0", is_it)
    }

    pub(super) fn until(&self, what: &str, is_it: impl Fn(&Value) -> bool) -> Result<Value> {
        assert!(!self.project.is_empty());
        for _ in 0..BEATS_MAX {
            let sheet = self.ask(what)?;
            assert!(sheet["version"].is_u64());
            if is_it(&sheet) {
                return Ok(sheet);
            }
            thread::sleep(BEAT);
        }
        bail!("the app never came to show it")
    }
}

impl Drop for App {
    fn drop(&mut self) {
        assert!(self.child.id() > 0);
        let _ = self.child.kill();
        assert!(self.child.wait().is_ok());
    }
}

pub(super) fn page(files: &[(&str, &str)], check: &str, given: &Value) -> Result<Value> {
    assert!(!files.is_empty());
    assert!(!check.is_empty());
    let dir = tempdir()?;
    for (name, text) in files {
        fs::write(dir.path().join(name), text)?;
    }
    fs::write(dir.path().join("check.ts"), check)?;
    let mut bun = Command::new("bun");
    bun.args(["--no-install", "check.ts"])
        .current_dir(dir.path());
    let given = serde_json::to_vec(given)?;
    let said = process::run(&mut bun, given, FIXTURE_BYTES_MAX, 20)?;
    Ok(serde_json::from_slice(&said)?)
}
