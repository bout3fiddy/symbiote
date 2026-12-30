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
    let results = main.results(&policy()?, "main", HEAD, None)?;
    assert!(reads.try_iter().all(|ask| ask.starts_with("GET ")));
    assert!(results.passed.contains("build"));
    assert!(results.failed["test"].text.contains("compiler stopped"));
    attempts()?;
    let (mut host, asked) = host(|_| (302, Value::Null));
    let told = host.results(&policy()?, BRANCH, HEAD, None)?;
    assert_eq!(told.failed["test"].text, "", "read a log that moved on");
    assert_eq!(asked.try_iter().last(), Some(format!("GET {ELSEWHERE}")));
    Ok(())
}

const UNREADABLE: &str = "unreadable";
const WIDE_JOBS: usize = 60;

fn attempts() -> Result<()> {
    for (history, rerun, confirmed) in [
        (vec!["test"], true, false),
        (vec!["", "test"], true, false),
        (vec!["", "test", "test"], false, true),
        (vec!["test", "test"], false, true),
        (vec!["test", "", "test"], false, true),
        (vec!["build", "test"], true, false),
        (vec!["", "build", "", "test"], false, false),
        (vec![UNREADABLE, "test"], true, false),
    ] {
        let attempt = history.len();
        let jobs = history
            .iter()
            .enumerate()
            .flat_map(|(i, name)| {
                let job = json!({"head_sha":HEAD, "name":name, "run_attempt":i+1,
                "conclusion":if name.is_empty() {"cancelled"} else {"failure"}});
                let mut wide = vec![job; WIDE_JOBS];
                wide[1..]
                    .iter_mut()
                    .for_each(|job| job["conclusion"] = json!("success"));
                wide
            })
            .collect::<Vec<_>>();
        let (mut retry, asked) = host(move |ask| {
            if ask.contains("/actions/runs?") {
                return (
                    200,
                    json!({"workflow_runs":[{
                        "id":12, "head_sha":HEAD, "status":"completed",
                        "conclusion":"failure", "run_attempt":attempt
                    }]}),
                );
            }
            if let Some((_, rest)) = ask.split_once("/actions/runs/12/attempts/") {
                let own = |job: &&Value| rest.starts_with(&format!("{}/", job["run_attempt"]));
                let jobs: Vec<_> = jobs.iter().filter(own).collect();
                if jobs.iter().any(|job| job["name"] == UNREADABLE) {
                    return (503, Value::Null);
                }
                return (200, json!({"total_count":jobs.len(),"jobs":jobs}));
            }
            (202, Value::Null)
        });
        let result = retry.rerun(&policy()?, HEAD)?;
        let posts = asked
            .try_iter()
            .filter(|ask| ask.starts_with("POST "))
            .count();
        assert_eq!(posts, usize::from(rerun), "rerun after {history:?}");
        assert_eq!(result.is_none(), rerun);
        if let Some(now) = result {
            assert_eq!(now.failed.contains_key("test"), confirmed);
        }
    }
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

fn repeated(head: &str, name: &str) -> Value {
    let jobs = [1, 2].map(|n| {
        json!({"head_sha":head,"name":name,
        "conclusion":"failure","run_attempt":n})
    });
    json!({"total_count":jobs.len(),"jobs":jobs})
}

pub(crate) fn parked(
    branch: String,
    head: String,
    main: String,
    version: std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> (Github, Receiver<String>) {
    host(move |ask| {
        let path = ask
            .split_once("repos/sample/project")
            .map_or(ask, |(_, path)| path);
        let path = path.split_once('?').map_or(path, |(path, _)| path);
        let update = version.load(std::sync::atomic::Ordering::Relaxed);
        let mixed = update == 4;
        let unavailable = update == 5;
        let data = match path {
            "" => json!({"id":1,"full_name":"sample/project","default_branch":"main"}),
            "/branches/main" => json!({"protected":true,"name":"main","commit":{"sha":main}}),
            _ if path.starts_with("/git/ref/") => json!({
                "ref":format!("refs/heads/{branch}"),"object":{"sha":head}
            }),
            _ if path.ends_with("/check-suites") => {
                let (id, name, sha) = if path.contains(&head) {
                    (1, branch.as_str(), &head)
                } else {
                    (2, "main", &main)
                };
                json!({"total_count":1,"check_suites":[{"id":id,"app":{"id":123},
                    "head_branch":name,"head_sha":sha,
                    "latest_check_runs_count":if id == 2 && mixed {2} else {1},
                    "updated_at":if id == 1 {update.min(2)} else {0},
                    "status":"completed",
                    "conclusion":if id == 1 && unavailable {"success"} else {"failure"}}]})
            }
            _ if path.ends_with("/check-runs") => {
                let (id, sha) = if path.contains("/1/") {
                    (1, &head)
                } else {
                    (2, &main)
                };
                let job = |name, end| {
                    json!({"name":name,"head_sha":sha,
                    "id":id,"app":{"id":123},"status":"completed","conclusion":end,
                    "check_suite":{"id":id}})
                };
                let jobs = match id {
                    1 if unavailable => vec![job("default", "success")],
                    2 if unavailable => vec![job("default", "failure")],
                    2 if mixed => vec![job("tests", "failure"), job("platform", "success")],
                    _ => vec![job("tests", "failure")],
                };
                json!({"total_count":jobs.len(),"check_runs":jobs})
            }
            "/actions/runs" if mixed || unavailable => json!({"workflow_runs":[{
                "id":12,"head_sha":main,"status":"completed","conclusion":"failure",
                "run_attempt":2 + 2 * u8::from(unavailable)
            }]}),
            _ if path.ends_with("/jobs") && unavailable => return (503, Value::Null),
            _ if path.ends_with("/jobs") => repeated(&main, "tests"),
            "/actions/runs" => json!({"workflow_runs":[]}),
            _ if path.ends_with("/logs") => {
                return (if update == 2 { 503 } else { 302 }, Value::Null);
            }
            _ => {
                assert_eq!(ask, format!("GET {ELSEWHERE}"));
                json!("same failure")
            }
        };
        (200, data)
    })
}

pub(crate) fn main_checks(head: String, conclusion: &'static str) -> (Github, Receiver<String>) {
    host(move |ask| {
        let path = ask.split_once('?').map_or(ask, |(path, _)| path);
        let data = if path.ends_with("/check-suites") {
            json!({"total_count":1,"check_suites":[{"id":2,"app":{"id":123},
                "head_branch":"main","head_sha":head,"latest_check_runs_count":1,
                "status":"completed","conclusion":conclusion}]})
        } else if path.ends_with("/actions/runs") {
            json!({"workflow_runs":[{"id":12,"head_sha":head,"status":"completed",
                "conclusion":"failure","run_attempt":2}]})
        } else if path.ends_with("/jobs") {
            repeated(&head, "default")
        } else if path.ends_with("/check-runs") {
            json!({"total_count":1,"check_runs":[{"name":"default","head_sha":head,
                "id":21,"app":{"id":123},"status":"completed","conclusion":conclusion,
                "check_suite":{"id":2}}]})
        } else {
            assert!(path.ends_with("/logs"));
            return (503, Value::Null);
        };
        (200, data)
    })
}
