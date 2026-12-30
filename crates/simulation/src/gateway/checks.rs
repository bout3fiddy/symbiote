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
    let (mut dropped, calls) = host(|_| (202, Value::Null));
    dropped.cancel(&policy()?, BRANCH, HEAD)?;
    let posts: Vec<_> = calls
        .try_iter()
        .filter(|ask| ask.starts_with("POST "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].ends_with("/actions/runs/13/cancel"));
    let (mut main, reads) = host(|url| {
        if url == format!("GET {ELSEWHERE}") {
            return (200, json!("compiler stopped"));
        }
        (302, Value::Null)
    });
    let results = main.results(&policy()?, "main", HEAD)?;
    assert!(reads.try_iter().all(|ask| ask.starts_with("GET ")));
    assert!(results.passed.contains("build"));
    assert!(results.failed["test"].text.contains("compiler stopped"));
    let (mut host, asked) = host(|_| (302, Value::Null));
    let told = host.results(&policy()?, BRANCH, HEAD)?;
    assert_eq!(told.failed["test"].text, "", "read a log that moved on");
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
    let suite = |branch| {
        json!({"id":12, "head_sha":HEAD, "head_branch":branch,
        "app":{"id":7}, "latest_check_runs_count":2})
    };
    let job = |id, name, end| {
        json!({"id":id, "name":name, "conclusion":end,
        "status":"completed", "app":{"id":7}, "head_sha":HEAD, "check_suite":{"id":12}})
    };
    Some(match path {
        "actions/runs" if ask.ends_with("per_page=100") => json!({
            "total_count": 3,
            "workflow_runs": [
                {"id": 12, "head_sha": HEAD, "head_branch": BRANCH, "status": "completed"},
                {"id": 13, "head_sha": HEAD, "head_branch": BRANCH, "status": "in_progress"},
                {"id": 14, "head_sha": HEAD, "head_branch": "main", "status": "queued"}
            ]
        }),
        _ if path == format!("commits/{HEAD}/check-suites") => {
            json!({"total_count":2,"check_suites":[suite("main"),suite(BRANCH)]})
        }
        "check-suites/12/check-runs" => json!({"total_count":2, "check_runs":[
            job(21, "test", "failure"), job(22, "build", "success")]}),
        _ => return None,
    })
}
