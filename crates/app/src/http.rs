use crate::Project;
use crate::assets::{self, Asset};
use crate::history;
use crate::yard::{Ask, News};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use symbiote_engine::{Repo, now_ms, process};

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
const PACK_BYTES_MIN: usize = 1024;
const PACK_SECS: u64 = 10;
const FRESH: &str = "Cache-Control: private, no-cache\r\n";
const _: () = {
    assert!(READ_BYTES < HEAD_BYTES_MAX);
    assert!(PATH_BYTES_MAX < HEAD_BYTES_MAX);
    assert!(PATIENCE.as_secs() < ANSWER_WAIT.as_secs());
};

const JSON: &str = "application/json";
pub const POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
const SCRIPTS: &str = "script-src 'self' 'sha256-0siFt1issbMmZYg/Bp2qDeu1+mvz1AjIp7WZglpfTY4='";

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
    takes: String,
    known: String,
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
            takes: header("accept-encoding"),
            known: header("if-none-match"),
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
    let length = match code.starts_with("304") {
        true => String::new(),
        false => format!("Content-Length: {}\r\n", body.len()),
    };
    let head = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\n{length}\
        Connection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
        Content-Security-Policy: {POLICY}; {SCRIPTS}\r\n{more}\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn packed(body: &[u8]) -> Option<Vec<u8>> {
    if body.len() < PACK_BYTES_MIN {
        return None;
    }
    let gzip = process::tool("gzip", |cmd| cmd.args(["-c", "-6"]));
    let small = process::run(gzip, body.to_vec(), body.len(), PACK_SECS).ok()?;
    assert!(!small.is_empty());
    assert!(small.len() <= body.len());
    Some(small)
}

fn give(
    stream: &mut TcpStream,
    request: &Request,
    kind: &str,
    more: &str,
    body: &[u8],
) -> Result<()> {
    assert!(more.ends_with("\r\n"));
    assert!(!body.is_empty());
    let mut name = DefaultHasher::new();
    body.hash(&mut name);
    let name = format!("\"{:016x}\"", name.finish());
    let more = format!("{more}Vary: Accept-Encoding\r\nETag: W/{name}\r\n");
    if request.known.contains(&name) {
        return send(stream, "304 Not Modified", kind, &more, b"");
    }
    let takes_it = kind == JSON && request.takes.contains("gzip");
    let small = takes_it.then(|| packed(body)).flatten();
    let Some(small) = small else {
        return send(stream, "200 OK", kind, &more, body);
    };
    let more = format!("{more}Content-Encoding: gzip\r\n");
    send(stream, "200 OK", kind, &more, &small)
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
            return Self::hand(&mut stream, &request, asset);
        }
        if request.path == "/api/live" {
            return self.live(&mut stream);
        }
        let Ok(body) = self.data(&request) else {
            let more = "Cache-Control: no-store\r\n";
            return send(&mut stream, "404 Not Found", JSON, more, b"null");
        };
        let more = format!("{FRESH}X-Now: {}\r\n", now_ms()?);
        give(&mut stream, &request, JSON, &more, &body)
    }

    fn hand(stream: &mut TcpStream, request: &Request, asset: &Asset) -> Result<()> {
        assert!(!asset.bytes.is_empty());
        assert!(asset.path.starts_with('/'));
        let version = request.value("v");
        if !version.is_empty() && version != assets::VERSION {
            let more = "Cache-Control: no-store\r\n";
            return send(
                stream,
                "404 Not Found",
                "text/plain",
                more,
                b"another build",
            );
        }
        let keep = if !version.is_empty() {
            "Cache-Control: max-age=31536000, immutable\r\n"
        } else if asset.lasting {
            "Cache-Control: max-age=604800\r\n"
        } else {
            "Cache-Control: no-cache\r\n"
        };
        let packed = if asset.packed {
            "Content-Encoding: gzip\r\n"
        } else {
            ""
        };
        let more = format!("{keep}{packed}");
        give(stream, request, asset.kind, &more, asset.bytes)
    }

    fn start(&self) -> Result<Vec<u8>> {
        assert!(!self.projects.is_empty());
        let keys: Vec<&str> = self.projects.iter().map(|each| &*each.key).collect();
        let mut body = serde_json::to_vec(&keys)?;
        body.splice(..0, *b"{\"names\":");
        body.extend_from_slice(b",\"yard\":");
        match &*self.projects {
            [project] => body.extend(Self::yard(project, (0, 0), true)?),
            _ => body.extend_from_slice(b"null"),
        }
        body.push(b'}');
        assert!(body.starts_with(b"{"));
        Ok(body)
    }

    fn data(&self, request: &Request) -> Result<Vec<u8>> {
        assert!(request.method == "GET");
        assert!(!request.path.is_empty());
        if request.path == "/api/projects" {
            let keys: Vec<&str> = self.projects.iter().map(|each| &*each.key).collect();
            return Ok(serde_json::to_vec(&keys)?);
        }
        if request.path == "/api/start" {
            return self.start();
        }
        let named = request.value("project");
        let found = self.projects.iter().find(|each| each.key == named);
        let project = found.context("no such project")?;
        let value = match request.path.as_str() {
            "/api/yard" => {
                let since = request.value("since").parse().unwrap_or(0);
                let boot = request.value("boot").parse().unwrap_or(0);
                let lean = request.value("lean");
                ensure!(["0", "1"].contains(&lean), "the page is older than the app");
                return Self::yard(project, (boot, since), lean == "1");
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

    fn yard(project: &Project, (boot, since): (u64, u64), is_lean: bool) -> Result<Vec<u8>> {
        assert!(!project.key.is_empty());
        let (reply, answer) = mpsc::sync_channel(1);
        project.asks.try_send(Ask::Yard {
            boot,
            since,
            is_lean,
            reply,
        })?;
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
        let say = |(project, version): (&String, &u64)| format!("data: {project} {version}\n\n");
        let mut last = BTreeMap::new();
        while !self.stop.load(Ordering::Acquire) {
            let lines: String = match feed.recv_timeout(HEARTBEAT) {
                Ok(News { project, version }) => {
                    let line = say((&project, &version));
                    last.insert(project, version);
                    line
                }
                Err(mpsc::RecvTimeoutError::Timeout) => last
                    .iter()
                    .map(say)
                    .fold(": here\n\n".into(), |all, line| all + &line),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            stream.write_all(lines.as_bytes())?;
            stream.flush()?;
        }
        Ok(())
    }
}
