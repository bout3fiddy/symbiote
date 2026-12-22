use super::*;
use std::sync::mpsc;
use std::time::Duration;

const WORKERS: usize = 2;
const QUEUE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn recovery() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(Runtime::Python),
            ..options()
        },
        emit: &mut |_| {},
    };
    for kind in ["length", "stop", "transport", "timeout"] {
        let mut team = Team {
            model: Fault(kind),
            sandbox: Disposable::new(case)?,
        };
        let run = ctl.round(&mut team)?.context("missing error")?;
        assert!(run.outcome == Outcome::Interrupted);
        assert!(repo.state()?.active.is_none(), "stuck after {kind}");
        let data = repo.inspect(run.ticket.id, false)?;
        let stage = data["stages"]
            .as_array()
            .and_then(|a| a.last())
            .context("no stage")?;
        assert!(stage["result"] == "error");
        assert!(stage["action"] == "hunt", "wrong failure");
        if kind == "length" {
            assert!(stage["meter"]["calls"][0]["finish_reason"] == "length");
            assert!(
                stage["meter"]["calls"][0]["output_tokens"] == 8192,
                "billing lost"
            );
        }
    }
    let mut recover_team = Team {
        model: RecoverNext {
            case,
            calls: 0,
            hunter: String::new(),
        },
        sandbox: Disposable::new(case)?,
    };
    let prev = (1..=4)
        .map(|id| repo.inspect(id, false))
        .collect::<Result<Vec<_>>>()?;
    let next = ctl.round(&mut recover_team)?.context("no next job")?;
    assert!(
        next.outcome == Outcome::Ready,
        "next job stalled: outcome={:?} hunter={} prev={:?}",
        next.outcome,
        recover_team.model.hunter,
        prev.iter()
            .map(|v| (
                v["run"]["id"].as_u64(),
                v["lens"].as_str(),
                v["stages"]
                    .as_array()
                    .and_then(|a| a.last())
                    .map(|s| (s["meter"]["model"].as_str(), s["meter"]["reason"].as_str()))
            ))
            .collect::<Vec<_>>()
    );
    Ok(())
}

struct Fault(&'static str);
impl Model for Fault {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |_| {
            if self.0 == "transport" || self.0 == "timeout" {
                bail!("{}", self.0);
            }
            Ok(json!({
                "choices": [{
                    "finish_reason": self.0,
                    "message":{
                        "content": "{"
                    }
                }],
                "usage":{
                    "prompt_tokens": 16899,
                    "completion_tokens": 8192
                }
            }))
        })
    }
}

struct RecoverNext {
    case: Sample,
    calls: usize,
    hunter: String,
}

impl Model for RecoverNext {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let model = request["model"].as_str().unwrap_or("");
            let answer = match self.calls {
                0 => {
                    self.hunter = model.to_owned();
                    assert!(
                        model == "glm-5.3",
                        "expected glm-5.3 after Ergo failure, got {model}"
                    );
                    json!({
                        "finding":{
                            "title": "clampToMaximum returns the larger input",
                            "probe": self.case.probe
                        }
                    })
                }
                1 | 2 | 4 | 5 => json!({"approve": true}),
                3 => json!({"before": self.case.before, "after": self.case.after}),
                _ => bail!("unexpected call"),
            };
            self.calls += 1;
            Ok(json!({
                "usage": {"input_tokens": 100, "output_tokens": 20},
                "choices": [{"finish_reason": "stop", "message": {"content": answer.to_string()}}]
            }))
        })
    }
}

pub(super) fn queue_replay() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join("second.py"), case.source)?;
    repo.git(&["add", "second.py"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"])?;
    let base = crate::delivery::preflight(&repo)?;
    let lease = repo.lease()?;
    assert!(repo.running()?);
    assert!(repo.lease().is_err(), "two owners");
    let (tx, rx) = mpsc::sync_channel(WORKERS);
    let mut releases = vec![];
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = vec![];
        for _ in 0..WORKERS {
            let (release, gate) = mpsc::sync_channel(1);
            let mut worker = Wait(tx.clone(), gate);
            releases.push(release);
            let github = Some(base.clone());
            let project = &repo;
            jobs.push(scope.spawn(move || {
                Controller {
                    repo: project,
                    options: Options {
                        github,
                        ..options()
                    },
                    emit: &mut |_| {},
                }
                .round(&mut worker)
            }));
        }
        let first = rx.recv_timeout(QUEUE_TIMEOUT)?;
        let second = rx.recv_timeout(QUEUE_TIMEOUT)?;
        assert!(first != second);
        assert!(
            repo.state()?.jobs.len() == WORKERS,
            "duplicate or stalled assignment"
        );
        for go in releases {
            go.send(())?;
        }
        for job in jobs {
            assert!(
                job.join()
                    .map_err(|_| anyhow::anyhow!("join"))??
                    .is_some_and(|r| r.outcome == Outcome::NoFinding),
                "failed completion"
            );
        }
        Ok(())
    })?;
    drop(lease);
    assert!(!repo.running()?);
    assert!(repo.state()?.jobs.is_empty());
    assert!(repo.state()?.recent.len() == WORKERS, "leaked jobs");
    Ok(())
}

struct Wait(mpsc::SyncSender<String>, mpsc::Receiver<()>);
impl Workers for Wait {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        _: &Snapshot,
        _: &mut symbiote_engine::Meter,
    ) -> Result<Reply> {
        match step {
            Step::Baseline => Ok(Reply::Baseline(true)),
            Step::Hunt => {
                self.0.send(plan.target.clone())?;
                self.1.recv_timeout(QUEUE_TIMEOUT)?;
                Ok(Reply::Hunt(None))
            }
            _ => bail!("unexpected step"),
        }
    }
}
