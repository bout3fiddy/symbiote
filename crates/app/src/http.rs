use crate::Project;
use crate::assets::{self, Asset};
use crate::history;
use crate::yard::{Ask, News};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use symbiote_engine::Repo;

const HEAD_BYTES_MAX: usize = 16 * 1024;
const READ_BYTES: usize = 2048;
pub const INVARIANTS_MAX: u32 = 8192;
const QUERY_PAIRS_MAX: usize = 8;
const PATH_BYTES_MAX: usize = 1024;
const SOURCE_BYTES_MAX: usize = 2 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(10);
const ANSWER_WAIT: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(15);
const NEWS_MAX: usize = 128;
const _: () = {
    assert!(READ_BYTES < HEAD_BYTES_MAX);
    assert!(PATH_BYTES_MAX < HEAD_BYTES_MAX);
    assert!(PATIENCE.as_secs() < ANSWER_WAIT.as_secs());
};

const JSON: &str = "application/json";
pub const POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

pub struct Desk {
    pub projects: Arc<[Project]>,
    pub stop: &'static AtomicBool,
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    host: String,
    site: String,
}

impl Request {
    fn read(stream: &mut TcpStream) -> Result<Self> {
        let mut head = Vec::with_capacity(READ_BYTES);
        let mut buffer = [0; READ_BYTES];
        while !head.windows(4).any(|end| end == b"\r\n\r\n") {
            let count = stream.read(&mut buffer)?;
            ensure!(count > 0, "request ended early");
            head.extend_from_slice(&buffer[..count]);
            ensure!(head.len() <= HEAD_BYTES_MAX, "request head too long");
        }
        assert!(head.len() >= 4);
        assert!(head.len() <= HEAD_BYTES_MAX);
        Self::parse(std::str::from_utf8(&head)?)
    }

    fn parse(head: &str) -> Result<Self> {
        assert!(!head.is_empty());
        assert!(head.len() <= HEAD_BYTES_MAX);
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default().to_owned();
        let target = first.next().context("missing target")?;
        ensure!(target.starts_with('/'), "expected a local path");
        ensure!(target.len() <= PATH_BYTES_MAX, "path too long");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let header = |name: &str| {
            head.split("\r\n")
                .skip(1)
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.trim().to_ascii_lowercase())
                .unwrap_or_default()
        };
        let query = query
            .split('&')
            .take(QUERY_PAIRS_MAX)
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| Ok((key.to_owned(), decode(value)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            method,
            path: path.to_owned(),
            query,
            host: header("host"),
            site: header("sec-fetch-site"),
        })
    }

    fn value(&self, name: &str) -> &str {
        assert!(!name.is_empty());
        assert!(self.query.len() <= QUERY_PAIRS_MAX);
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value)
    }

    fn welcome(&self) -> bool {
        assert!(self.path.starts_with('/'));
        assert!(self.host.len() <= HEAD_BYTES_MAX);
        let name = self.host.rsplit_once(':').map_or(&*self.host, |(n, _)| n);
        let known = matches!(name, "localhost" | "127.0.0.1") || name.ends_with(".ts.net");
        let shell = self.path == "/";
        known && (shell || matches!(&*self.site, "" | "same-origin" | "none"))
    }
}

fn decode(text: &str) -> Result<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let pair = bytes.get(at + 1..at + 3).context("cut escape")?;
            out.push(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?);
            at += 3;
        } else {
            out.push(if bytes[at] == b'+' { b' ' } else { bytes[at] });
            at += 1;
        }
    }
    assert_eq!(at, bytes.len());
    assert!(out.len() <= bytes.len());
    Ok(String::from_utf8(out)?)
}

fn send(stream: &mut TcpStream, code: &str, kind: &str, more: &str, body: &[u8]) -> Result<()> {
    assert!(code.len() >= 3);
    assert!(more.is_empty() || more.ends_with("\r\n"));
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
        Connection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
        Content-Security-Policy: {POLICY}\r\n{more}\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

pub fn safe_path(path: &str) -> bool {
    let plain = !path.is_empty() && path.len() <= PATH_BYTES_MAX && !path.starts_with(['-', '/']);
    let clean = plain
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."));
    assert!(!clean || plain);
    assert!(!clean || !path.contains("//"));
    clean
}

impl Desk {
    pub fn answer(&self, mut stream: TcpStream) -> Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        let request = Request::read(&mut stream)?;
        assert!(request.path.starts_with('/'));
        assert!(request.query.len() <= QUERY_PAIRS_MAX);
        if !request.welcome() {
            return send(&mut stream, "403 Forbidden", "text/plain", "", b"not here");
        }
        if request.method != "GET" {
            return send(&mut stream, "405 Method Not Allowed", "text/plain", "", b"");
        }
        if let Some(asset) = assets::find(&request.path) {
            return Self::hand(&mut stream, asset);
        }
        if request.path == "/api/live" {
            return self.live(&mut stream);
        }
        let (code, body) = match self.data(&request) {
            Ok(body) => ("200 OK", body),
            Err(_) => ("404 Not Found", b"null".to_vec()),
        };
        send(
            &mut stream,
            code,
            JSON,
            "Cache-Control: no-store\r\n",
            &body,
        )
    }

    fn hand(stream: &mut TcpStream, asset: &Asset) -> Result<()> {
        assert!(!asset.bytes.is_empty());
        assert!(asset.path.starts_with('/'));
        let keep = if asset.lasting {
            "Cache-Control: max-age=604800\r\n"
        } else {
            "Cache-Control: no-cache\r\n"
        };
        let packed = if asset.packed {
            "Content-Encoding: gzip\r\n"
        } else {
            ""
        };
        send(
            stream,
            "200 OK",
            asset.kind,
            &format!("{keep}{packed}"),
            asset.bytes,
        )
    }

    fn data(&self, request: &Request) -> Result<Vec<u8>> {
        assert!(request.method == "GET");
        assert!(!request.path.is_empty());
        if request.path == "/api/projects" {
            let keys: Vec<&str> = self.projects.iter().map(|each| &*each.key).collect();
            return Ok(serde_json::to_vec(&keys)?);
        }
        let named = request.value("project");
        let found = self.projects.iter().find(|each| each.key == named);
        let project = found.context("no such project")?;
        let value = match request.path.as_str() {
            "/api/yard" => {
                let since = request.value("since").parse().unwrap_or(0);
                let boot = request.value("boot").parse().unwrap_or(0);
                return Self::yard(project, boot, since);
            }
            "/api/moves" => return Self::moves(project),
            "/api/run" => {
                let id: u64 = request.value("id").parse()?;
                let mut run = project.repo.inspect(id, true)?;
                let proof = run["evidence"].take();
                json!({"run": run, "proof": proof})
            }
            "/api/case" => {
                let bug: u64 = request.value("bug").parse()?;
                ensure!(bug > 0);
                project.repo.case_file(bug)?
            }
            "/api/changes" => {
                let run: u64 = request.value("run").parse()?;
                ensure!(run > 0);
                json!({"changes": project.repo.changes(run)?})
            }
            "/api/file" => history::file(&project.repo, request.value("path"))?,
            "/api/invariants" => project.repo.invariants(INVARIANTS_MAX)?,
            "/api/source" => {
                Self::source(&project.repo, request.value("path"), request.value("head"))?
            }
            _ => anyhow::bail!("no such page"),
        };
        Ok(serde_json::to_vec(&value)?)
    }

    fn yard(project: &Project, boot: u64, since: u64) -> Result<Vec<u8>> {
        assert!(boot < u64::MAX);
        assert!(since < u64::MAX);
        let (reply, answer) = mpsc::sync_channel(1);
        project.asks.try_send(Ask::Yard { boot, since, reply })?;
        Ok(answer.recv_timeout(ANSWER_WAIT)?)
    }

    fn moves(project: &Project) -> Result<Vec<u8>> {
        assert!(!project.key.is_empty());
        let (reply, answer) = mpsc::sync_channel(1);
        project.asks.try_send(Ask::Moves(reply))?;
        let moves = answer.recv_timeout(ANSWER_WAIT)?;
        assert!(!moves.is_empty());
        Ok(moves)
    }

    fn source(repo: &Repo, path: &str, head: &str) -> Result<Value> {
        ensure!(safe_path(path), "bad path");
        let named = (7..=64).contains(&head.len()) && head.bytes().all(|b| b.is_ascii_hexdigit());
        assert!(!path.starts_with('-'));
        assert!(!named || head.len() >= 7);
        let read = |at: &str| {
            let name = format!("{at}:{path}");
            repo.bytes(&["show", &name], vec![], SOURCE_BYTES_MAX)
        };
        let bytes = if named { read(head) } else { read("HEAD") }.or_else(|_| read("HEAD"))?;
        Ok(json!({"text": String::from_utf8_lossy(&bytes)}))
    }

    fn live(&self, stream: &mut TcpStream) -> Result<()> {
        let (news, feed) = mpsc::sync_channel(NEWS_MAX);
        for project in self.projects.iter() {
            project.asks.try_send(Ask::Follow(news.clone()))?;
        }
        drop(news);
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
            Cache-Control: no-store\r\nConnection: close\r\n\r\nretry: 2000\n\n";
        assert!(head.ends_with("\n\n"));
        assert!(head.contains("event-stream"));
        stream.write_all(head.as_bytes())?;
        while !self.stop.load(Ordering::Acquire) {
            let line = match feed.recv_timeout(HEARTBEAT) {
                Ok(News { project, version }) => format!("data: {project} {version}\n\n"),
                Err(mpsc::RecvTimeoutError::Timeout) => ": here\n\n".to_owned(),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            stream.write_all(line.as_bytes())?;
            stream.flush()?;
        }
        Ok(())
    }
}
