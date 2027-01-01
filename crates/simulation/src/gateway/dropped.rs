use crate::pace::{booked, booked_with};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::Read;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;
use symbiote_core::dispatch::Fault;
use symbiote_core::request::Charge;
use symbiote_engine::process::MODEL_KEY;
use symbiote_engine::{BudgetStop, Origin, now_ms};
use symbiote_providers::boundless::{Boundless, Keys};
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::catalog::{GLM, Profile, resolve};
use symbiote_providers::model::{Effort, Message, Usage};
use symbiote_providers::{Model, Request, Response};
use tempfile::tempdir;
use ureq::middleware::MiddlewareNext;
use ureq::{Agent, Body, SendBody, http};

const NEVER: usize = usize::MAX;
const TOKENS: (u32, u32, u32) = (1_000, 800, 7);
const EARLIER_MS: u64 = 9_000;
const LAG_MS: u64 = 3_000;
const BODY_BYTES_MAX: usize = 2 << 20;
const CTX_400_CODE: &str =
    r#"{"error":{"code":"context_length_exceeded","message":"too many tokens"}}"#;
const CTX_400_MSG: &str =
    r#"{"error":{"type":"invalid_request_error","message":"maximum context length is 1048576"}}"#;
static LEAVES: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug)]
enum Answer {
    Whole,
    Unpriced,
    Cut,
    Status(u16),
    Rejected(u16, &'static str),
}
use Answer::{Cut, Rejected, Status, Unpriced, Whole};

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Answered,
    Asks(Fault),
    Stops,
}
use End::{Answered, Asks, Stops};

struct Scene {
    answer: Answer,
    listed_at: usize,
    list: List,
    end: End,
    is_priced: bool,
    is_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum List {
    Readable,
    Endless,
    Down,
}

impl Scene {
    fn is_settled(&self) -> bool {
        self.list == List::Readable && (self.listed_at < NEVER || !self.is_open)
    }
}

struct Exchange {
    line: String,
    body: Vec<u8>,
    send: SyncSender<http::Response<Body>>,
}

fn wire<'a>(pace: &'a Pace, keys: Keys, stop: fn() -> bool) -> (Boundless<'a>, Receiver<Exchange>) {
    let (sender, receiver) = sync_channel(1);
    let play = move |req: http::Request<SendBody<'_>>, _: MiddlewareNext<'_>| {
        let (send, take) = sync_channel(1);
        let line = format!(
            "{} {}",
            req.method(),
            req.uri().path_and_query().expect("path")
        );
        let mut body = vec![];
        req.into_body()
            .into_reader()
            .take(BODY_BYTES_MAX as u64 + 1)
            .read_to_end(&mut body)?;
        assert!(body.len() <= BODY_BYTES_MAX);
        assert!(line.starts_with("GET ") || line.starts_with("POST "));
        sender
            .try_send(Exchange { line, body, send })
            .expect("unexpected request");
        Ok(take
            .recv_timeout(Duration::from_secs(30))
            .expect("missing response"))
    };
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .middleware(play)
        .build();
    let model = Boundless::over(
        "https://example.invalid/v1",
        keys,
        pace,
        stop,
        config.into(),
    );
    (model, receiver)
}

pub(super) fn replay() -> Result<()> {
    let scene = |answer, listed_at, end, is_priced, is_open| Scene {
        answer,
        listed_at,
        list: List::Readable,
        end,
        is_priced,
        is_open,
    };
    let unread = |list| Scene {
        list,
        ..scene(Status(502), 1, Stops, false, true)
    };
    let asks = |code, fault| scene(Status(code), NEVER, Asks(fault), false, false);
    let refused = |code, body, fault| scene(Rejected(code, body), NEVER, Asks(fault), false, false);
    let scenes = [
        scene(Whole, NEVER, Answered, true, false),
        scene(Unpriced, 1, Answered, false, true),
        scene(Cut, 1, Asks(Fault::Lost), true, false),
        scene(Cut, 2, Asks(Fault::Lost), true, false),
        scene(Cut, 4, Stops, false, true),
        scene(Cut, NEVER, Stops, false, true),
        scene(Status(502), NEVER, Stops, false, true),
        scene(Status(503), 2, Asks(Fault::Lost), true, false),
        unread(List::Down),
        unread(List::Endless),
        asks(429, Fault::RateLimited(7)),
        asks(401, Fault::RateLimited(600)),
        asks(402, Fault::RateLimited(600)),
        asks(400, Fault::UnsupportedHistory),
        asks(413, Fault::ContextOverflow),
        refused(400, CTX_400_CODE, Fault::ContextOverflow),
        refused(400, CTX_400_MSG, Fault::ContextOverflow),
        refused(
            400,
            r#"{"error":{"code":"invalid_request"}}"#,
            Fault::UnsupportedHistory,
        ),
    ];
    thread::scope(|scope| {
        let plays: Vec<_> = scenes
            .iter()
            .map(|scene| scope.spawn(|| play(scene)))
            .collect();
        let mut plays = plays.into_iter().map(|play| play.join());
        plays.try_for_each(|play| play.expect("a scene stopped"))
    })?;
    leaves()?;
    leaves_unfinished()?;
    probe_delay()?;
    without_value()
}

fn probe_delay() -> Result<()> {
    use symbiote_core::pace::Refusal;
    let dir = tempdir()?;
    let start = now_ms()?;
    let before = Pace::at(dir.path(), start)?;
    let sent = before.send(GLM, None)?.ok().context("missing request")?;
    before.refused(&sent, Refusal::Concurrency, 1)?;
    let pace = Pace::at(dir.path(), start + 1000)?;
    let probe = pace.send(GLM, None)?.ok().context("missing probe")?;
    assert_eq!(probe.at_ms, start + 1000);
    let profile = resolve(GLM).context("missing model")?;
    let (mut model, listener) = wire(&pace, keys(), || false);
    thread::scope(|scope| {
        let server = scope.spawn(move || -> Result<()> {
            let call = listener.recv_timeout(Duration::from_secs(30))?;
            reply(call.send, Whole)
        });
        let (answer, _) = ask(&mut model, profile, &origin());
        drop(model);
        answer?;
        server.join().expect("the provider stopped")?;
        assert_eq!(pace.now_ms()?, probe.at_ms + 500);
        pace.settle(&probe, &Charge::Answered(0))
    })
}

fn without_value() -> Result<()> {
    let dir = tempdir()?;
    let limits = r#"{"BOUNDLESS_API_KEY":{},"BOUNDLESS_API_KEY_2":{}}"#;
    std::fs::write(dir.path().join("budget.json"), limits)?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let keys = Keys::from([("BOUNDLESS_API_KEY_2".to_owned(), "key".to_owned())]);
    let (mut model, listener) = wire(&pace, keys, || false);
    let origin = origin();
    let profile = resolve(GLM).context("missing model")?;
    thread::scope(|scope| {
        let server = scope.spawn(move || -> Result<()> {
            let call = listener.recv_timeout(Duration::from_secs(30))?;
            reply(call.send, Whole)
        });
        let (answer, _) = ask(&mut model, profile, &origin);
        server.join().expect("the provider stopped")?;
        let usage = answer.context("one missing key stops the other")?.usage;
        let shared = Pace::acquire_in(dir.path(), None)?;
        assert_eq!(shared.accounts()[MODEL_KEY].retry_ms, 0);
        assert_eq!(shared.accounts()[MODEL_KEY].today.refusals, 0);
        assert_eq!(usage.estimated_nano_usd, Some(price(profile)?));
        Ok(())
    })
}

fn origin() -> Origin {
    let origin = Origin {
        project: "a".into(),
        run: 7,
        attempt: 5,
        step: "any".into(),
    };
    assert!(origin.run > 0);
    origin
}

fn leaves() -> Result<()> {
    LEAVES.store(false, Ordering::Release);
    let dir = tempdir()?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    let (mut model, listener) = wire(&pace, keys(), || LEAVES.load(Ordering::Acquire));
    let origin = origin();
    let profile = resolve(GLM).context("missing model")?;
    let price = price(profile)?;
    thread::scope(|scope| {
        let server = scope.spawn(move || -> Result<()> {
            let call = listener.recv_timeout(Duration::from_secs(30))?;
            LEAVES.store(true, Ordering::Release);
            reply(call.send, Whole)
        });
        let (answer, _) = ask(&mut model, profile, &origin);
        server.join().expect("the provider stopped")?;
        let usage = answer.context("cut off a paid answer")?.usage;
        assert_eq!(usage.estimated_nano_usd, Some(price));
        let (answer, spent) = ask(&mut model, profile, &origin);
        assert!(answer.is_err_and(|error| error.is::<BudgetStop>()));
        assert!(spent.is_none(), "asked while leaving");
        assert_eq!(booked(dir.path())?, (price, 0));
        Ok(())
    })
}

fn leaves_unfinished() -> Result<()> {
    let profile = resolve(GLM).context("missing model")?;
    let origin = origin();
    for answer in [Cut, Status(502)] {
        LEAVES.store(false, Ordering::Release);
        let dir = tempdir()?;
        let pace = Pace::at(dir.path(), now_ms()?)?;
        let (mut model, listener) = wire(&pace, keys(), || LEAVES.load(Ordering::Acquire));
        thread::scope(|scope| {
            let server = scope.spawn(move || -> Result<()> {
                let call = listener.recv_timeout(Duration::from_secs(30))?;
                LEAVES.store(true, Ordering::Release);
                reply(call.send, answer)?;
                if let Ok(look) = listener.recv_timeout(Duration::from_secs(5)) {
                    status(look.send, 200, r#"{"data":[],"has_more":false}"#)?;
                }
                Ok(())
            });
            let (outcome, spent) = ask(&mut model, profile, &origin);
            drop(model);
            server.join().expect("the provider stopped")?;
            let error = outcome.err().context("failed call succeeded")?;
            assert_eq!(error.downcast_ref(), Some(&BudgetStop::CANCELLED));
            assert!(!error.is::<Fault>());
            assert!(spent.is_some());
            Ok::<_, anyhow::Error>(())
        })?;
    }
    LEAVES.store(false, Ordering::Release);
    let dir = tempdir()?;
    let pace = Pace::at(dir.path(), now_ms()?)?;
    let play = move |req: http::Request<SendBody<'_>>, _: MiddlewareNext<'_>| {
        if req.method() == "POST" {
            LEAVES.store(true, Ordering::Release);
            return Err(ureq::Error::ConnectionFailed);
        }
        Ok(http::Response::builder()
            .status(200)
            .header("Content-Type", "application/json")
            .body(Body::builder().data(r#"{"data":[],"has_more":false}"#))
            .expect("list response"))
    };
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .middleware(play)
        .build();
    let mut model = Boundless::over(
        "https://example.invalid/v1",
        keys(),
        &pace,
        || LEAVES.load(Ordering::Acquire),
        config.into(),
    );
    let (outcome, spent) = ask(&mut model, profile, &origin);
    let error = outcome.err().context("transport error succeeded")?;
    assert_eq!(error.downcast_ref(), Some(&BudgetStop::CANCELLED));
    assert!(!error.is::<Fault>());
    assert!(spent.is_some());
    Ok(())
}

fn keys() -> Keys {
    Keys::from([(MODEL_KEY.to_owned(), "key".to_owned())])
}

fn play(scene: &Scene) -> Result<()> {
    let dir = tempdir()?;
    let start = now_ms()?;
    let pace = Pace::at(dir.path(), start)?;
    let (mut model, listener) = wire(&pace, keys(), || false);
    thread::scope(|scope| {
        let server = scope.spawn(|| serve(listener, dir.path(), scene, &pace));
        let told = converse(&mut model, &pace, dir.path(), scene);
        drop(model);
        told.with_context(|| format!("{:?} listed at {}", scene.answer, scene.listed_at))?;
        let elapsed = pace.now_ms()? - start;
        let expected = match scene.answer {
            Unpriced => 8_000,
            Cut | Status(502 | 503) => match scene.listed_at {
                1 if scene.list == List::Readable => 5_000,
                2 => 7_000,
                _ => 12_000,
            },
            _ => 0,
        };
        assert_eq!(elapsed, expected, "wrong listing schedule");

        let asked = server.join().expect("the provider stopped")?;
        assert_eq!(asked, 1 + usize::from(scene.is_settled()));
        Ok(())
    })
}

fn converse(model: &mut Boundless<'_>, pace: &Pace, home: &Path, scene: &Scene) -> Result<()> {
    let profile = resolve(GLM).context("missing model")?;
    let price = price(profile)?;
    let origin = origin();
    let (reply, spent) = ask(model, profile, &origin);
    let end = match &reply {
        Ok(_) => Answered,
        Err(error) => match error.downcast_ref::<Fault>() {
            Some(fault) => Asks(*fault),
            None if error.is::<BudgetStop>() => Stops,
            None => bail!("no decision"),
        },
    };
    assert_eq!(end, scene.end);
    let usage = reply.map_or(spent.unwrap_or_default(), |reply| reply.usage);
    let paid = scene.is_priced.then_some(price);
    assert_eq!(usage.estimated_nano_usd, paid);
    let is_sent = !matches!(
        scene.answer,
        Status(400..=402 | 413 | 429) | Rejected(400..=402 | 413 | 429, _)
    );
    assert_eq!(usage.request, is_sent.then_some(1));
    let booked = |home: &Path| booked_with(home, &Pace::at(home, pace.now_ms()?)?);
    let paid = paid.unwrap_or_default();
    assert_eq!(booked(home)?, (paid, u32::from(scene.is_open)));
    let held = pace.send(GLM, Some(&origin))?;
    let waits = scene.is_open
        || matches!(
            scene.answer,
            Status(401 | 402 | 429) | Rejected(401 | 402 | 429, _)
        );
    assert_eq!(held.is_err(), waits, "asked again blindly");
    if let Ok(other) = held {
        pace.settle(&other, &Charge::Refused)?;
    }
    if !scene.is_settled() {
        return Ok(());
    }
    let look = "UPDATE request SET next_ms = 0 WHERE charge IS NULL";
    let reopen = "UPDATE account SET record = json_set(record, '$.retry_ms', 0)";
    store(home).change(|db| Ok(db.execute(look, ())? + db.execute(reopen, ())?))?;
    let (reply, spent) = ask(model, profile, &origin);
    assert_eq!(reply?.usage.estimated_nano_usd, Some(price));
    assert!(spent.is_none());
    let late = u64::from(scene.is_open) * price;
    assert_eq!(booked(home)?, (paid + late + price, 0));
    Ok(())
}

fn ask(
    model: &mut Boundless<'_>,
    profile: Profile,
    origin: &Origin,
) -> (Result<Response>, Option<Usage>) {
    let reply = model.complete(Request {
        profile,
        effort: profile.effort(Effort::High, false),
        max_tokens: 100,
        messages: &[Message::User("find a bug".into())],
        can_call: false,
        origin: Some(origin),
        last_request: None,
        keep: None,
    });
    (reply, model.take_failure_usage())
}

fn price(profile: Profile) -> Result<u64> {
    let (input, cached, output) = TOKENS;
    let price = profile.estimate_nano_usd(input, cached, output);
    price.context("missing price")
}

fn serve(listener: Receiver<Exchange>, home: &Path, scene: &Scene, pace: &Pace) -> Result<usize> {
    let (mut asked, mut looks, mut rows, mut is_blind) = (0, 0, vec![], false);
    for Exchange { line, body, send } in listener {
        if line.starts_with("POST /v1/chat/completions") {
            let model = &serde_json::from_slice::<Value>(&body)?["model"];
            let now = pace.now_ms()?;
            if rows.is_empty() {
                rows.push(row(home, "other", model, 1_000_000, now - EARLIER_MS)?);
            }
            rows.push(row(
                home,
                &asked.to_string(),
                model,
                TOKENS.2,
                now + LAG_MS,
            )?);
            let answer = [scene.answer, Whole][asked];
            asked += 1;
            reply(send, answer)?;
        } else if line.starts_with("GET /v1/requests?model=glm-5.3&start=") {
            looks += 1;
            let is_shown = looks >= scene.listed_at;
            let rows = &rows[..if is_shown { rows.len() } else { 1 }];
            let span = span_ms(&line)?;
            let rows = rows.iter().filter(|(at_ms, _)| span.contains(at_ms));
            let rows: Vec<_> = rows.map(|(_, row)| row).collect();
            is_blind |= rows.is_empty();
            let list = json!({"data": rows, "has_more": scene.list == List::Endless});
            let code = [200, 500][usize::from(scene.list == List::Down)];
            status(send, code, &list.to_string())?;
        } else {
            bail!("unexpected request {line}");
        }
    }
    ensure!(!is_blind, "looked where nothing can stand");
    Ok(asked)
}

fn span_ms(line: &str) -> Result<Range<u64>> {
    let number = |name: &str| -> Result<u64> {
        let (_, rest) = line.split_once(name).context("no time span")?;
        let secs = rest.split('&').next().unwrap_or_default();
        Ok(secs.parse::<u64>()? * 1000)
    };
    Ok(number("&start=")?..number("&end=")?)
}

fn row(home: &Path, nr: &str, model: &Value, output: u32, at_ms: u64) -> Result<(u64, Value)> {
    let sql = "SELECT json_quote(strftime('%Y-%m-%dT%H:%M:%fZ', ?1 / 1000.0, 'unixepoch'))";
    let stamp: Vec<String> = store(home).read(sql, [at_ms])?;
    let (input, cached, _) = TOKENS;
    let row = json!({
        "id": format!("req_{nr}"), "created_at": stamp[0], "duration_ms": 1,
        "model": model, "input_tokens": input, "cached_tokens": cached,
        "output_tokens": output,
    });
    Ok((at_ms, row))
}

fn reply(send: SyncSender<http::Response<Body>>, answer: Answer) -> Result<()> {
    let (input, cached, output) = TOKENS;
    let text = json!({"choices":[{"delta":{"content":"{\"finding\":null}"}}]});
    let mut last = json!({
        "choices":[{"delta":{}, "finish_reason":"stop"}],
        "usage":{"prompt_tokens":input, "completion_tokens":output,
            "prompt_tokens_details":{"cached_tokens":cached}},
    });
    if matches!(answer, Unpriced) {
        last["usage"] = Value::Null;
    }
    let data = match answer {
        Whole | Unpriced => format!("data: {text}\n\ndata: {last}\n\ndata: [DONE]\n\n"),
        Cut => format!("data: {text}\n\n"),
        Status(code) => return status(send, code, "8 requests at once"),
        Rejected(code, body) => return status(send, code, body),
    };
    let reply = http::Response::builder()
        .header("Content-Type", "text/event-stream")
        .body(Body::builder().data(data))?;
    send.try_send(reply).expect("reader left");
    Ok(())
}

fn status(send: SyncSender<http::Response<Body>>, code: u16, body: &str) -> Result<()> {
    assert!((200..600).contains(&code));
    assert!(!body.is_empty());
    let reply = http::Response::builder()
        .status(code)
        .header("Content-Type", "application/json")
        .header("Retry-After", "7")
        .body(Body::builder().data(body.to_owned()))?;
    send.try_send(reply).expect("reader left");
    Ok(())
}
