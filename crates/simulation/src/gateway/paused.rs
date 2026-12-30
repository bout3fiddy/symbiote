use super::dropped::read;
use anyhow::{Result, ensure};
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use symbiote_providers::github::agent;

const REFUSED: &str = "Resource not accessible by integration";
const LIMITED: &str = "You have exceeded a secondary rate limit";
const PAUSE: Duration = Duration::from_millis(1_100);

pub(super) fn replay() -> Result<()> {
    for (code, hint, text, is_pause) in [
        (403, "X-RateLimit-Remaining: 9", REFUSED, false),
        (422, "Retry-After: 60", "Validation failed", false),
        (403, "X-RateLimit-Remaining: 9", LIMITED, true),
        (429, "X-RateLimit-Remaining: 9", "", true),
        (403, "Retry-After: 60", REFUSED, true),
        (
            403,
            "X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 9999999999",
            "",
            true,
        ),
    ] {
        let head = format!("{code} Any\r\n{hint}");
        assert_eq!(asked(&head, text, Duration::ZERO)?, !is_pause, "{head}");
    }
    assert!(
        asked("403 Any\r\nRetry-After: 1", "", PAUSE)?,
        "never again"
    );
    Ok(())
}

fn asked(head: &str, text: &str, wait: Duration) -> Result<bool> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let url = format!("http://{}/", listener.local_addr()?);
    let answer = |head: &str, text: &str| -> Result<()> {
        let (mut stream, _) = listener.accept()?;
        read(&stream)?;
        let size = format!("Content-Length: {}\r\nConnection: close", text.len());
        write!(stream, "HTTP/1.1 {head}\r\n{size}\r\n\r\n{text}")?;
        Ok(())
    };
    let agent = agent();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let first = scope.spawn(|| answer(head, text));
        let told = agent.get(&url).call();
        first.join().expect("the host stopped")?;
        let why = told.err().map(|why| why.to_string()).unwrap_or_default();
        thread::sleep(wait);
        listener.set_nonblocking(true)?;
        let second = scope.spawn(|| {
            for _ in 0..100 {
                let finished = done.load(Ordering::Acquire);
                if answer("200 Any", "").is_ok() {
                    return true;
                }
                if finished {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            false
        });
        let is_told = agent.get(&url).call().is_ok();
        done.store(true, Ordering::Release);
        let is_asked = second.join().expect("the host stopped");
        ensure!(is_told == is_asked, "{why}: an answer without a question");
        ensure!(is_told || why.contains("asked for a pause"), "{why}");
        Ok(is_told)
    })
}
