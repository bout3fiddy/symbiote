mod assets;
mod code;
mod groups;
mod history;
mod http;
mod map;
mod measure;
mod names;
mod runs;
mod yard;

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;
use symbiote_engine::Repo;

const CONNECTIONS_MAX: usize = 64;
const ASKS_MAX: usize = 256;
const ACCEPT_REST: Duration = Duration::from_millis(8);
const _: () = {
    assert!(CONNECTIONS_MAX < ASKS_MAX);
    assert!(ACCEPT_REST.as_millis() < 100);
};

pub type Budget = fn() -> Result<Value>;

pub struct Options {
    pub port: u16,
    pub budget: Budget,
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

pub fn run(
    repo: Repo,
    options: Options,
    stop: &'static AtomicBool,
    ready: impl FnOnce(&str),
) -> Result<()> {
    ensure!(repo.state_dir.is_absolute(), "expected absolute state");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))
        .with_context(|| format!("port {} is taken, choose another", options.port))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    assert!(address.ip().is_loopback());
    assert!(address.port() > 0);
    let repo = Arc::new(repo);
    let (asks, inbox) = mpsc::sync_channel(ASKS_MAX);
    let owner = yard::Yard::new(Arc::clone(&repo), asks.clone(), options.budget)?;
    let owner = thread::spawn(move || owner.serve(&inbox, stop));
    ready(&format!("http://{address}"));
    let seats = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        ensure!(!owner.is_finished(), "the app stopped reading its state");
        let Ok((stream, peer)) = listener.accept() else {
            thread::sleep(ACCEPT_REST);
            continue;
        };
        assert!(peer.ip().is_loopback());
        let Some(seat) = Seat::take(&seats) else {
            continue;
        };
        let desk = http::Desk {
            repo: Arc::clone(&repo),
            asks: asks.clone(),
            stop,
        };
        thread::spawn(move || {
            let _seat = seat;
            let _ = desk.answer(stream);
        });
    }
    drop(asks);
    ensure!(owner.join().is_ok(), "the app stopped badly");
    Ok(())
}
