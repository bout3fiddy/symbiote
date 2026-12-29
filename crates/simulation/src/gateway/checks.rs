use anyhow::Result;
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, sync_channel};
use symbiote_engine::acceptance::{Policy, Remote};
use symbiote_providers::github::Github;
use ureq::http::{Request, Response};
use ureq::middleware::MiddlewareNext;
use ureq::{Agent, Body, SendBody};

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const BRANCH: &str = "symbiote/1-0123456789ab";
const ELSEWHERE: &str = "https://logs.example/21";
const ASKED_MAX: usize = 32;

pub(crate) fn replay() -> Result<()> {
    let failures = "--- FAIL: foo\n(fail) foo";
    let [lines, tests] = symbiote_providers::github::symptoms(failures);
    assert_eq!(tests.join("\n"), failures);
    assert!(tests.iter().all(|test| lines.contains(test)));
    let (mut host, asked) = host(|_| (302, Value::Null));
    let told = host.failure(&policy()?, BRANCH, HEAD);
    assert!(told.is_err(), "read a log that moved on");
    assert_eq!(asked.try_iter().last(), Some(format!("GET {ELSEWHERE}")));
    Ok(())
}

fn policy() -> Result<Policy> {
    let policy = json!({
        "repository": "any/any", "repository_id": 1, "branch": "main", "app_id": 7,
        "checks": ["build", "test"],
    });
    Ok(serde_json::from_value(policy)?)
}

fn host(
    other: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static,
) -> (Github, Receiver<String>) {
    let (told, asked) = sync_channel(ASKED_MAX);
    let play = move |request: Request<SendBody<'_>>, _: MiddlewareNext<'_>| {
        let ask = format!("{} {}", request.method(), request.uri());
        let (status, reply) = answer(&ask).map_or_else(|| other(&ask), |reply| (200, reply));
        told.try_send(ask).expect("asks without end");
        if status >= 400 {
            return Err(ureq::Error::StatusCode(status));
        }
        let head = Response::builder().status(status);
        let head = head.header("location", ELSEWHERE);
        Ok(head.body(Body::builder().data(reply.to_string()))?)
    };
    let agent = Agent::config_builder().middleware(play).build();
    (Github::over(agent.into(), "ghu_any"), asked)
}

fn answer(ask: &str) -> Option<Value> {
    let (_, path) = ask.split_once("/repos/any/any/")?;
    assert!(ask.starts_with("GET ") || ask.starts_with("POST ") || ask.starts_with("DELETE "));
    let path = path.split('?').next()?;
    let test = json!({"id": 21, "name": "test", "conclusion": "failure"});
    Some(match path {
        "actions/runs" => json!({"workflow_runs": [{"id": 12, "conclusion": "failure"}]}),
        "actions/runs/12/jobs" => json!({"jobs": [test]}),
        _ => return None,
    })
}
