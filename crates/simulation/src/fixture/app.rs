use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Stdio};
use std::thread;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(100);
const BEAT: Duration = Duration::from_millis(50);
const BEATS_MAX: usize = 400;
const ANSWER_BYTES_MAX: u64 = 4 * 1024 * 1024;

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

    pub(super) fn ask(&self, what: &str) -> Result<Value> {
        assert!(!what.is_empty());
        let (address, project) = (&self.address, &self.project);
        let mut stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        let sign = if what.contains('?') { '&' } else { '?' };
        let path = format!("/api/{what}{sign}project={project}");
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n")?;
        let mut reply = String::new();
        stream.take(ANSWER_BYTES_MAX).read_to_string(&mut reply)?;
        let (head, body) = reply.split_once("\r\n\r\n").context("half an answer")?;
        ensure!(head.starts_with("HTTP/1.1 200 "), "{what}: {head}");
        assert!(!body.is_empty());
        Ok(serde_json::from_str(body)?)
    }

    pub(super) fn sheet(&self, is_it: impl Fn(&Value) -> bool) -> Result<Value> {
        assert!(!self.project.is_empty());
        for _ in 0..BEATS_MAX {
            let sheet = self.ask("yard")?;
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
