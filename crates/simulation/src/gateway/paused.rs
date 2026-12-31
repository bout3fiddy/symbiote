use anyhow::{Result, ensure};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use symbiote_providers::github::quiet;
use ureq::http::{Request, Response};
use ureq::middleware::MiddlewareNext;
use ureq::{Agent, Body, SendBody};

const REFUSED: &str = "Resource not accessible by integration";
const LIMITED: &str = "You have exceeded a secondary rate limit";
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
        assert_eq!(asked(&head, text, 0)?, !is_pause, "{head}");
    }
    assert!(
        asked("403 Any\r\nRetry-After: 1", "", 1_100)?,
        "never again"
    );
    Ok(())
}

fn asked(head: &str, text: &str, wait: u64) -> Result<bool> {
    let clock = Arc::new(AtomicU64::new(1000));
    let now = clock.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let (status, hints) = head.split_once(" Any").expect("status");
    let status = status.parse::<u16>()?;
    let hints = hints.to_owned();
    let body = text.to_owned();
    let play = move |_: Request<SendBody<'_>>, _: MiddlewareNext<'_>| {
        let at = calls.fetch_add(1, Ordering::Relaxed);
        assert!(at <= 1);
        let mut reply = Response::builder();
        if at == 0 {
            reply = reply.status(status);
            for line in hints.lines().filter(|line| !line.is_empty()) {
                let (name, value) = line.split_once(": ").expect("hint");
                reply = reply.header(name, value);
            }
        }
        Ok(reply.body(Body::builder().data(body.clone()))?)
    };
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .middleware(quiet(move || Ok(now.load(Ordering::Relaxed))))
        .middleware(play)
        .build();
    let agent = Agent::new_with_config(config);
    let ask = || agent.get("https://example.invalid/").call();
    let why = ask().expect_err("expected a refusal").to_string();
    assert_eq!(count.load(Ordering::Relaxed), 1);
    clock.fetch_add(wait, Ordering::Relaxed);
    let told = ask().is_ok();
    ensure!(
        told == (count.load(Ordering::Relaxed) == 2),
        "{why}: an answer without a question"
    );
    ensure!(told || why.contains("asked for a pause"), "{why}");
    Ok(told)
}
