mod assets;
mod code;
mod ends;
mod groups;
mod history;
mod http;
mod map;
mod measure;
mod moves;
mod names;
mod pack;
mod rows;
mod runs;
mod yard;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use symbiote_engine::Repo;

const CONNECTIONS_MAX: usize = 64;
const ASKS_MAX: usize = 256;
const PROJECTS_MAX: usize = 17;
const ACCEPT_REST: Duration = Duration::from_millis(8);
const ANSWER_REST: Duration = Duration::from_secs(1);
const ANSWER_BYTES: u64 = 4096;
const _: () = {
    assert!(CONNECTIONS_MAX < ASKS_MAX);
    assert!(PROJECTS_MAX < CONNECTIONS_MAX);
    assert!(ACCEPT_REST.as_millis() < 100);
};

pub type Budget = fn() -> Result<Value>;

pub struct Options {
    pub port: u16,
    pub budget: Budget,
}

struct Project {
    key: String,
    repo: Arc<Repo>,
    asks: mpsc::SyncSender<yard::Ask>,
}

struct Seat(Arc<AtomicUsize>);

impl Seat {
    fn take(seats: &Arc<AtomicUsize>) -> Option<Self> {
        let before = seats.fetch_add(1, Ordering::AcqRel);
        let seat = Self(Arc::clone(seats));
        assert!(before <= CONNECTIONS_MAX);
        assert!(seat.0.load(Ordering::Acquire) > 0);
        (before < CONNECTIONS_MAX).then_some(seat)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let before = self.0.fetch_sub(1, Ordering::AcqRel);
        assert!(before > 0);
        assert!(before <= CONNECTIONS_MAX + 1);
    }
}

fn key_of(repo: &Repo, taken: &[Project]) -> String {
    assert!(taken.len() < PROJECTS_MAX);
    let origin = repo.git(&["remote", "get-url", "origin"]);
    let place = origin.unwrap_or_else(|_| repo.root.to_string_lossy().into_owned());
    let name = place.trim_end_matches('/').rsplit(['/', ':']).next();
    let plain: String = name
        .unwrap_or_default()
        .trim_end_matches(".git")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let plain = if plain.is_empty() {
        "project".to_owned()
    } else {
        plain
    };
    let same = |key: &str| taken.iter().any(|each| each.key == key);
    let key = (2..=PROJECTS_MAX + 1)
        .map(|n| format!("{plain}-{n}"))
        .find(|key| !same(key))
        .filter(|_| same(&plain))
        .unwrap_or(plain);
    assert!(!key.contains([' ', '/']));
    assert!(!same(&key));
    key
}

fn asked(address: SocketAddr) -> std::io::Result<String> {
    assert!(address.ip().is_loopback());
    assert!(address.port() > 0);
    let mut stream = TcpStream::connect_timeout(&address, ANSWER_REST)?;
    stream.set_read_timeout(Some(ANSWER_REST))?;
    stream.set_write_timeout(Some(ANSWER_REST))?;
    write!(
        stream,
        "GET /api/projects HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )?;
    let mut reply = String::new();
    stream.take(ANSWER_BYTES).read_to_string(&mut reply)?;
    Ok(reply)
}

pub fn open_at(port: u16) -> Option<String> {
    if port == 0 {
        return None;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    assert!(address.ip().is_loopback());
    assert_eq!(address.port(), port);
    let reply = asked(address).ok()?;
    let own = reply.starts_with("HTTP/1.1 200 ") && reply.contains(http::POLICY);
    own.then(|| format!("http://{address}"))
}

pub fn run(
    repos: Vec<Repo>,
    options: Options,
    stop: &'static AtomicBool,
    ready: impl FnOnce(&str),
) -> Result<()> {
    ensure!(!repos.is_empty(), "no project to show, attach one first");
    ensure!(repos.len() <= PROJECTS_MAX, "too many projects");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))
        .with_context(|| format!("port {} is taken, choose another", options.port))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    assert!(address.ip().is_loopback());
    assert!(address.port() > 0);
    let mut projects = Vec::with_capacity(repos.len());
    let mut owners = Vec::with_capacity(repos.len());
    for repo in repos {
        let (asks, inbox) = mpsc::sync_channel(ASKS_MAX);
        let key = key_of(&repo, &projects);
        let repo = Arc::new(repo);
        let owner = yard::Yard::new(Arc::clone(&repo), &key, asks.clone(), options.budget)?;
        owners.push(thread::spawn(move || owner.serve(&inbox, stop)));
        projects.push(Project { key, repo, asks });
    }
    let projects: Arc<[Project]> = projects.into();
    ready(&format!("http://{address}"));
    let seats = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        let lost = owners.iter().any(thread::JoinHandle::is_finished);
        ensure!(!lost, "the app stopped reading its state");
        let Ok((stream, peer)) = listener.accept() else {
            thread::sleep(ACCEPT_REST);
            continue;
        };
        assert!(peer.ip().is_loopback());
        let Some(seat) = Seat::take(&seats) else {
            continue;
        };
        let desk = http::Desk {
            projects: Arc::clone(&projects),
            stop,
        };
        thread::spawn(move || {
            let _seat = seat;
            let _ = desk.answer(stream);
        });
    }
    drop(projects);
    for owner in owners {
        ensure!(owner.join().is_ok(), "the app stopped badly");
    }
    Ok(())
}
