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
    let (mut dropped, calls) = host(|ask| {
        if ask.contains("/actions/runs?") {
            return (
                200,
                json!({
                    "total_count": 3,
                    "workflow_runs": [
                        {"id": 12, "head_sha": HEAD, "head_branch": BRANCH, "status": "completed"},
                        {"id":13,"head_sha":HEAD,"head_branch":BRANCH,"status":"in_progress"},
                        {"id": 14, "head_sha": HEAD, "head_branch": "main", "status": "queued"}
                    ]
                }),
            );
        }
        (202, Value::Null)
    });
    dropped.cancel(&policy()?, BRANCH, HEAD)?;
    let posts: Vec<_> = calls
        .try_iter()
        .filter(|ask| ask.starts_with("POST "))
        .collect();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].ends_with("/actions/runs/13/cancel"));
    let (mut main, reads) = host(|url| {
        if url.contains("/actions/runs?") {
            return check_workflow("main");
        }
        if url == format!("GET {ELSEWHERE}") {
            return (200, json!("compiler stopped"));
        }
        (302, Value::Null)
    });
    let results = main.results(&policy()?, "main", HEAD, None)?;
    assert!(reads.try_iter().all(|ask| ask.starts_with("GET ")));
    assert!(results.passed.contains("1 / build"));
    assert!(results.failed["1 / test"].text.contains("compiler stopped"));
    attempts()?;
    distinct_workflows()?;
    let (mut host, asked) = host(|url| {
        if url.contains("/actions/runs?") {
            return check_workflow(BRANCH);
        }
        (302, Value::Null)
    });
    let told = host.results(&policy()?, BRANCH, HEAD, None)?;
    assert_eq!(told.failed["1 / test"].text, "", "read a log that moved on");
    assert_eq!(asked.try_iter().last(), Some(format!("GET {ELSEWHERE}")));
    Ok(())
}

fn check_workflow(branch: &str) -> (u16, Value) {
    (
        200,
        json!({"total_count":1,"workflow_runs":[{
            "id":12,"workflow_id":1,"check_suite_id":12,"head_sha":HEAD,"head_branch":branch,
            "status":"completed","conclusion":"failure","run_attempt":1
        }]}),
    )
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
        (vec!["test", "passed", "test"], true, false),
        (vec!["build", "test"], true, false),
        (vec!["", "build", "", "test"], false, false),
        (vec![UNREADABLE, "test"], true, false),
    ] {
        let attempt = history.len();
        let jobs = history
            .iter()
            .enumerate()
            .flat_map(|(i, name)| {
                let (name, end) = match *name {
                    "passed" => ("test", "success"),
                    "" => ("test", "cancelled"),
                    name => (name, "failure"),
                };
                let job = json!({"head_sha":HEAD, "name":name, "run_attempt":i+1,
                "conclusion":end,"id":21});
                let mut wide = vec![job; WIDE_JOBS];
                wide[1..].iter_mut().for_each(|job| {
                    job["name"] = json!("other");
                    job["conclusion"] = json!("success");
                });
                wide
            })
            .collect::<Vec<_>>();
        let (mut retry, asked) = host(move |ask| {
            if ask.contains("/actions/runs?") {
                return (
                    200,
                    json!({"total_count":1,"workflow_runs":[{
                        "head_branch":"main","id":12, "workflow_id":1, "check_suite_id":12,
                        "head_sha":HEAD, "status":"completed",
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
        let result = retry.rerun(&policy()?, HEAD, &[HEAD])?;
        let posts = asked
            .try_iter()
            .filter(|ask| ask.starts_with("POST "))
            .count();
        assert_eq!(posts, usize::from(rerun), "rerun after {history:?}");
        assert_eq!(result.is_none(), rerun);
        if let Some(now) = result {
            assert_eq!(now.failed.contains_key("1 / test"), confirmed);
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
        let location = reply
            .as_str()
            .filter(|_| status == 302)
            .unwrap_or(ELSEWHERE);
        let head = head.header("location", location);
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
        "app":{"id":7}, "latest_check_runs_count":2,"status":"completed","conclusion":"failure"})
    };
    let job = |id, name, end| {
        json!({"id":id, "name":name, "conclusion":end,
        "status":"completed", "app":{"id":7}, "head_sha":HEAD, "check_suite":{"id":12}})
    };
    Some(match path {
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
                if path.contains("/1/") {
                    parked_jobs(1, &head, mixed, unavailable)
                } else {
                    parked_jobs(2, &main, mixed, unavailable)
                }
            }
            "/actions/runs" if ask.contains(&head) => json!({"total_count":1,"workflow_runs":[{
                "id":11,"workflow_id":1,"check_suite_id":1,"head_sha":head,"head_branch":branch,
                "status":"completed","conclusion":if unavailable {"success"} else {"failure"},
                "run_attempt":2}]}),
            "/actions/runs" => json!({"total_count":1,"workflow_runs":[{
                "head_branch":"main",
                "id":12,"workflow_id":1,"check_suite_id":2,"head_sha":main,
                "status":"completed","conclusion":"failure",
                "run_attempt":2 + 2 * u8::from(unavailable)}]}),
            _ if path.ends_with("/jobs") && unavailable => return (503, Value::Null),
            _ if path.ends_with("/jobs") => repeated(&main, "tests"),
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

fn parked_jobs(id: u64, sha: &str, mixed: bool, unavailable: bool) -> Value {
    assert!((1..=2).contains(&id));
    assert!(!mixed || !unavailable);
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

pub(crate) fn main_checks(
    head: String,
    conclusion: &'static str,
    workflow: u64,
) -> (Github, Receiver<String>) {
    host(move |ask| {
        let path = ask.split_once('?').map_or(ask, |(path, _)| path);
        let data = if path.ends_with("/check-suites") {
            json!({"total_count":1,"check_suites":[{"id":2,"app":{"id":123},
                "head_branch":"main","head_sha":head,"latest_check_runs_count":1,
                "status":"completed","conclusion":conclusion}]})
        } else if path.ends_with("/actions/runs") {
            json!({"total_count":1,"workflow_runs":[{
                "head_branch":"main","id":12,"workflow_id":workflow,"check_suite_id":2,
                "head_sha":head,"status":"completed",
                "conclusion":conclusion,"run_attempt":2}]})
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

pub(crate) fn sequence(commits: Vec<(String, &'static str)>) -> (Github, Receiver<String>) {
    sequence_with_jobs(commits, true, 202)
}

pub(crate) fn sequence_with_jobs(
    commits: Vec<(String, &'static str)>,
    available: bool,
    first_post: u16,
) -> (Github, Receiver<String>) {
    let status = std::sync::atomic::AtomicU16::new(first_post);
    host(move |ask| {
        if ask.starts_with("POST ") {
            let code = status.swap(202, std::sync::atomic::Ordering::Relaxed);
            return (code, Value::Null);
        }
        if let Some((_, id)) = ask.split_once("https://logs.example/case-") {
            return (200, json!(format!("(fail) case-{id}")));
        }
        if let Some((_, job)) = ask.split_once("/actions/jobs/") {
            let id = job.trim_end_matches("/logs");
            return (302, json!(format!("https://logs.example/case-{id}")));
        }
        if ask.ends_with("/sample/project") {
            return (
                200,
                json!({"id":1,"full_name":"sample/project","default_branch":"main"}),
            );
        }
        if ask.ends_with("/branches/main") {
            let head = &commits.last().expect("main").0;
            return (
                200,
                json!({"protected":true,"name":"main","commit":{"sha":head}}),
            );
        }
        if let Some((_, pair)) = ask.split_once("/compare/") {
            let (base, tip) = pair.split_once("...").expect("comparison");
            assert!(tip.starts_with(&commits.last().expect("main").0));
            assert!(commits.iter().any(|(sha, _)| sha == base));
            return (
                200,
                json!({"status":"ahead","base_commit":{"sha":base},
                    "merge_base_commit":{"sha":base}}),
            );
        }
        if ask.contains("/actions/runs?") {
            let mut runs = vec![];
            for (i, (sha, end)) in commits.iter().enumerate().rev() {
                if ask.contains(sha) {
                    let attempt = 1 + u8::from(*end == "cancelled");
                    runs.push(
                        json!({"head_branch":"main","id":i+1,"workflow_id":1,"check_suite_id":i+1,
                        "head_sha":sha,
                        "status":"completed","conclusion":end,"run_attempt":attempt}),
                    );
                }
            }
            return (200, json!({"total_count":runs.len(),"workflow_runs":runs}));
        }
        if !available && ask.contains("/jobs?") {
            return (200, json!({"total_count":0,"jobs":[]}));
        }
        sequence_jobs(ask, &commits)
    })
}

fn sequence_jobs(ask: &str, commits: &[(String, &str)]) -> (u16, Value) {
    if ask.contains("/check-suites?") {
        let mut suites = vec![];
        for (index, (sha, end)) in commits.iter().enumerate().rev() {
            if ask.contains(sha) {
                suites.push(json!({"id":index+1,"app":{"id":123},
                    "head_branch":"main","head_sha":sha,"status":"completed",
                    "latest_check_runs_count":u8::from(*end != "cancelled"),"conclusion":end}));
            }
        }
        return (
            200,
            json!({"total_count":suites.len(),"check_suites":suites}),
        );
    }
    for (index, (sha, result)) in commits.iter().enumerate().rev() {
        let id = index + 1;
        let run = format!("/actions/runs/{id}/");
        let suite = format!("/check-suites/{id}/");
        if !ask.contains(sha) && !ask.contains(&run) && !ask.contains(&suite) {
            continue;
        }
        let retried = *result == "cancelled";
        let end = if retried && ask.contains("/attempts/1/") {
            "failure"
        } else {
            *result
        };
        let job = json!({"head_sha":sha,"name":"default","id":id,"check_suite":{"id":id},
                "app":{"id":123},"status":"completed","conclusion":end,
                "output":{"summary":format!("(fail) case-{id}")}});
        let checks = ask.contains("/check-runs?");
        assert!(checks || ask.contains("/jobs?"));
        let key = if checks { "check_runs" } else { "jobs" };
        let jobs = if end == "cancelled" {
            vec![]
        } else {
            vec![job]
        };
        let reply = json!({"total_count":jobs.len(),(key):jobs});
        return (200, reply);
    }
    (200, json!({"total_count":0,"check_suites":[]}))
}

fn distinct_workflows() -> Result<()> {
    let mut policy = policy()?;
    policy.repository = "sample/project".into();
    for attempt in [4, 3, 5] {
        let (mut host, calls) = host(move |ask| simultaneous(ask, attempt));
        let now = host.rerun(&policy, HEAD, &[HEAD])?;
        let posts: Vec<_> = calls
            .try_iter()
            .filter(|ask| ask.starts_with("POST "))
            .collect();
        if attempt == 3 {
            assert!(now.is_none());
            assert_eq!(posts.len(), 1);
            assert!(posts[0].ends_with("/actions/runs/12/rerun-failed-jobs"));
            continue;
        }
        assert!(posts.is_empty());
        let now = now.expect("settled");
        assert_eq!(now.failed.len(), if attempt == 4 { 2 } else { 1 });
        let first = &now.failed["1 / test"].text;
        assert!(first.contains("case-11") && first.contains("case-12"));
        assert!(!first.contains("case-2"));
        if attempt == 4 {
            let second = &now.failed["2 / test"].text;
            assert!(second.contains("case-23") && second.contains("case-24"));
            assert!(!second.contains("case-1"));
        } else {
            assert!(now.passed.contains("2 / test"));
            assert!(!now.passed.contains("1 / test"));
        }
    }
    for (field, invalid) in [
        ("workflow_id", None),
        ("workflow_id", Some(0)),
        ("check_suite_id", None),
        ("check_suite_id", Some(11)),
        ("id", Some(11)),
    ] {
        let (mut host, calls) = host(move |ask| {
            let (code, mut data) = simultaneous(ask, 4);
            if ask.contains("/actions/runs?") {
                data["workflow_runs"][1][field] = json!(invalid);
            }
            (code, data)
        });
        assert!(host.rerun(&policy, HEAD, &[HEAD]).is_err());
        assert!(calls.try_iter().all(|ask| ask.starts_with("GET ")));
    }
    Ok(())
}

fn simultaneous(ask: &str, attempt: u8) -> (u16, Value) {
    if ask.starts_with("POST ") {
        return (202, Value::Null);
    }
    if ask.ends_with("/logs") {
        return (503, Value::Null);
    }
    let end = if matches!(attempt, 2 | 5) {
        "success"
    } else {
        "failure"
    };
    if ask.contains("/actions/runs?") {
        return (
            200,
            json!({"total_count":2,"workflow_runs":[
            {"head_branch":"main","id":11,"workflow_id":1,"check_suite_id":11,"head_sha":HEAD,
                "status":"completed","conclusion":"failure","run_attempt":2},
            {"head_branch":"main","id":12,"workflow_id":2,"check_suite_id":12,"head_sha":HEAD,
                "status":"completed","conclusion":end,"run_attempt":attempt}]}),
        );
    }
    if ask.contains("/check-suites?") {
        let suites = [11, 12].map(|id| {
            json!({"id":id,"app":{"id":7},"head_sha":HEAD,"head_branch":"main",
                "latest_check_runs_count":1})
        });
        return (200, json!({"total_count":2,"check_suites":suites}));
    }
    let checks = ask.contains("/check-runs?");
    let second = ask.contains("/12/");
    let suite = if second { 12 } else { 11 };
    let latest = if second { attempt } else { 2 };
    let n = (1..=latest)
        .find(|n| ask.contains(&format!("/attempts/{n}/")))
        .unwrap_or(latest);
    let id = if second { 20 + n } else { 10 + n };
    let end = if second && matches!(n, 2 | 5) {
        "success"
    } else {
        "failure"
    };
    let job = json!({"head_sha":HEAD,"name":"test","id":id,"check_suite":{"id":suite},
        "app":{"id":7},"status":"completed","conclusion":end,
        "output":{"summary":format!("(fail) case-{id}")}});
    let key = if checks { "check_runs" } else { "jobs" };
    (200, json!({"total_count":1,(key):[job]}))
}

pub(crate) fn mixed_jobs(
    head: String,
    end: &'static str,
    jobs: [&'static str; 2],
    previous: &'static str,
) -> (Github, Receiver<String>) {
    host(move |ask| {
        let path = ask.split_once('?').map_or(ask, |(path, _)| path);
        if path.ends_with("/check-suites") {
            let suite = json!({"id":2,"app":{"id":123},"head_branch":"main","head_sha":head,
                "latest_check_runs_count":2,"status":"completed","conclusion":end});
            return (200, json!({"total_count":1,"check_suites":[suite]}));
        }
        if path.ends_with("/actions/runs") {
            let run = json!({"head_branch":"main","id":12,"workflow_id":1,
                "check_suite_id":2,"head_sha":head,
                "status":"completed","conclusion":end,"run_attempt":4});
            return (200, json!({"total_count":1,"workflow_runs":[run]}));
        }
        if path.ends_with("/logs") {
            return (503, Value::Null);
        }
        let job = |id, conclusion: &str| {
            json!({"id":id,"name":"default","head_sha":head,"check_suite":{"id":2},
                "app":{"id":123},"status":"completed","conclusion":conclusion,
                "output":{"summary":"(fail) mixed"}})
        };
        let latest = [job(21, jobs[0]), job(22, jobs[1])];
        if path.ends_with("/check-runs") {
            return (200, json!({"total_count":2,"check_runs":latest}));
        }
        assert!(path.ends_with("/jobs"));
        if path.contains("/attempts/4/") {
            return (200, json!({"total_count":2,"jobs":latest}));
        }
        assert!(path.contains("/attempts/3/"));
        (200, json!({"total_count":1,"jobs":[job(20, previous)]}))
    })
}

pub(crate) const PULL_JOB: &str = "integration (debug, shared libraries, incremental builds, \
    compatibility checks, alternate architecture, slow network, cold cache, shard 17)";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Trial {
    Shared,
    Distinct,
    NoLog,
    Passed(&'static str),
    SkippedParent(&'static str),
    Green,
    MixedGreen,
    UnknownGreen,
    Deleted,
    DeletedGreen,
    DeletedRunning,
}

impl Trial {
    fn jobs(self, suite: u64, job: impl Fn(u64, &str, &str) -> Value) -> Vec<Value> {
        assert!(matches!(suite, 1 | 2));
        const { assert!(PULL_JOB.len() > 128) };
        let mut jobs = vec![];
        if self == Self::MixedGreen {
            if suite == 1 {
                let mut regression = job(24, "regression", "failure");
                regression["output"]["summary"] = json!("(fail) regression");
                jobs.push(regression);
            } else {
                jobs.push(job(25, "regression", "success"));
            }
        }
        if self == Self::UnknownGreen {
            if suite == 1 {
                let mut unknown = job(26, "optional", "failure");
                unknown["output"]["summary"] = json!("(fail) optional");
                jobs.push(unknown);
            } else {
                jobs.push(job(27, "optional", "cancelled"));
            }
        }
        if let Self::Passed(test) = self {
            for id in 100..164 {
                jobs.push(job(id, &format!("build {id}"), "success"));
            }
            if suite == 1 {
                jobs.push(job(21, PULL_JOB, "success"));
                let mut other = job(23, "separate", "failure");
                other["output"]["summary"] = json!(format!("(fail) {test}"));
                jobs.push(other);
                return jobs;
            }
        }
        if suite == 2 {
            if matches!(self, Self::SkippedParent(_) | Self::Passed(_)) {
                jobs.push(job(28, PULL_JOB, "skipped"));
            }
            let green = matches!(
                self,
                Self::Green | Self::MixedGreen | Self::UnknownGreen | Self::DeletedGreen
            );
            let end = if green { "success" } else { "failure" };
            jobs.push(job(22, "default", end));
        } else {
            let mut failed = job(21, PULL_JOB, "failure");
            if self != Self::NoLog {
                let test = match self {
                    Self::SkippedParent(test) => test,
                    Self::Distinct => "other",
                    _ => "fresh",
                };
                failed["output"]["summary"] = json!(format!("(fail) {test}"));
            }
            jobs.push(failed);
        }
        jobs
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Parent {
    Passed,
    NoLog,
    Same,
    Missing,
    NoSuite,
    EmptyMissing,
    AllSkipped,
    Pending,
    Running,
    Cancelled,
    CancelledRun,
    OtherWorkflow,
    Unknown,
    Conflict,
    NewTest,
    Flaky,
    MixedUnknown,
    Peer(Trial),
}

impl Parent {
    fn jobs(self, sha: &str, suite: u64) -> Vec<Value> {
        use Parent::*;
        assert!(matches!(suite, 1 | 2));
        assert!(!sha.is_empty());
        let job = |id, name: &str, end: &str| {
            let status = if end == "pending" {
                "queued"
            } else {
                "completed"
            };
            json!({"id":id,"name":name,"head_sha":sha,"check_suite":{"id":suite},
                "app":{"id":123},"status":status,"conclusion":end})
        };
        if let Peer(trial) = self {
            return trial.jobs(suite, job);
        }
        if self == EmptyMissing {
            return if suite == 1 {
                vec![job(21, "tests", "cancelled")]
            } else {
                vec![]
            };
        }
        let mut a = job(21, "alpha", "failure");
        if self != NoLog {
            a["output"]["summary"] = json!("(fail) fresh");
        }
        if suite == 1 {
            if self == MixedUnknown {
                let mut b = job(22, "beta", "failure");
                b["output"]["summary"] = json!("(fail) extra");
                return vec![a, b];
            }
            return vec![a];
        }
        assert_eq!(suite, 2);
        if self == NoSuite {
            return vec![];
        }
        if self == AllSkipped {
            return vec![job(22, "default", "skipped"), job(23, "alpha", "skipped")];
        }
        let beta_end = if self == MixedUnknown {
            "cancelled"
        } else {
            "failure"
        };
        let mut jobs = vec![job(22, "beta", beta_end)];
        if self != Missing {
            let end = match self {
                Same | NewTest | Conflict | MixedUnknown => "failure",
                Pending | Running => "pending",
                Cancelled => "cancelled",
                _ => "success",
            };
            let mut parent = job(23, "alpha", end);
            if end == "failure" {
                let test = if self == NewTest { "old" } else { "fresh" };
                parent["output"]["summary"] = json!(format!("(fail) {test}"));
            }
            jobs.push(parent);
        }
        if self == Conflict {
            jobs.push(job(24, "alpha", "success"));
        }
        jobs
    }
}

fn suite_reply(
    parent: Parent,
    candidate: bool,
    suite: u64,
    sha: &str,
    name: &str,
    jobs: &[Value],
) -> (Value, &'static str) {
    assert!(matches!(suite, 1 | 2));
    assert!(!sha.is_empty());
    let missing = !candidate && matches!(parent, Parent::NoSuite | Parent::EmptyMissing);
    let running = candidate && parent == Parent::Peer(Trial::DeletedRunning)
        || !candidate && parent == Parent::Running;
    let passed = |job: &Value| job["conclusion"] == "success" || job["conclusion"] == "skipped";
    let green = !candidate && !missing && jobs.iter().all(passed);
    let end = if missing {
        "cancelled"
    } else if green {
        "success"
    } else {
        "failure"
    };
    let reply = json!({"total_count":1,"check_suites":[{
        "id":suite,"app":{"id":123},"head_branch":name,"head_sha":sha,
        "latest_check_runs_count":jobs.len(),"conclusion":end,
        "status":if running {"queued"} else {"completed"}
    }]});
    (reply, end)
}

pub(crate) fn comparison(
    branch: String,
    head: String,
    main: String,
    parent: Parent,
) -> (Github, Receiver<String>) {
    assert!(!branch.is_empty());
    assert_ne!(head, main);
    comparison_at(branch, head, main.clone(), main, parent)
}

pub(crate) fn comparison_at(
    branch: String,
    head: String,
    main: String,
    tip: String,
    parent: Parent,
) -> (Github, Receiver<String>) {
    use Trial::{Deleted, DeletedGreen, DeletedRunning};
    use std::sync::atomic::{AtomicBool, Ordering};
    assert_ne!(head, main);
    assert_ne!(head, tip);
    let gone = matches!(
        parent,
        Parent::Peer(Deleted | DeletedGreen | DeletedRunning)
    );
    let deleted = AtomicBool::new(gone);
    host(move |ask| {
        let (_, path) = ask.split_once("repos/sample/project").expect("repository");
        let path = path.split('?').next().expect("path");
        let candidate = ask.contains(&head) || path.contains("/check-suites/1/");
        let (suite, sha, name) = if candidate {
            (1, &head, branch.as_str())
        } else {
            (2, &main, "main")
        };
        let jobs = parent.jobs(sha, suite);
        let (suites, end) = suite_reply(parent, candidate, suite, sha, name, &jobs);
        let data = match path {
            "" => json!({"id":1,"full_name":"sample/project","default_branch":"main"}),
            "/branches/main" => json!({"protected":true,"name":"main","commit":{"sha":tip}}),
            _ if path == format!("/compare/{head}...{tip}") => json!({
                "base_commit":{"sha":head},"merge_base_commit":{"sha":main},"status":"diverged"
            }),
            _ if path == format!("/git/refs/heads/{branch}") => {
                assert!(ask.starts_with("DELETE "));
                assert!(!deleted.swap(true, Ordering::Relaxed));
                return (204, Value::Null);
            }
            _ if path == format!("/git/ref/heads/{branch}") => {
                if deleted.load(Ordering::Relaxed) {
                    return (404, Value::Null);
                }
                json!({"ref":format!("refs/heads/{branch}"),"object":{"sha":head}})
            }
            _ if path.ends_with("/check-suites") => suites,
            _ if path.ends_with("/check-runs") => {
                json!({"total_count":jobs.len(),"check_runs":jobs})
            }
            "/actions/runs" => {
                let workflow = 1 + u64::from(!candidate && parent == Parent::OtherWorkflow);
                let cancelled = !candidate && parent == Parent::CancelledRun;
                let unknown = !candidate && parent == Parent::Unknown;
                json!({"total_count":1,"workflow_runs":[{
                    "id":10+suite,"workflow_id":workflow,
                    "check_suite_id":if unknown {3} else {suite},
                    "head_sha":sha,"head_branch":name,"run_attempt":4,"status":"completed",
                    "conclusion":if cancelled {"cancelled"} else {end}
                }]})
            }
            _ if path.ends_with("/jobs") => {
                assert!(path.starts_with("/actions/runs/12/attempts/"));
                json!({"total_count":jobs.len(),"jobs":jobs})
            }
            _ if path.ends_with("/logs") => return (503, Value::Null),
            _ => panic!("unexpected comparison operation {path}"),
        };
        (200, data)
    })
}
