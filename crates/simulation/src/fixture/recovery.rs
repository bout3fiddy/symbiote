use super::*;
use intent::controller;
use std::collections::BTreeSet;
use std::sync::mpsc;
use std::time::Duration;
use symbiote_core::line::Kind;
use symbiote_engine::{line::take, now_ms};
use symbiote_providers::catalog::MODELS;

const WORKERS: usize = 3;
const QUEUE_TIMEOUT: Duration = Duration::from_secs(100);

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
    pair::waiting(&repo, case)?;
    let mut waiting = Vec::new();
    for kind in ["length", "stop", "transport", "timeout"] {
        let mut team = Team {
            model: Fault(kind),
            sandbox: Disposable::new(case)?,
        };
        let run = ctl.round(&mut team)?.context("missing error")?;
        assert!(run.outcome == Outcome::Interrupted);
        assert!(repo.working()?.is_empty(), "stuck after {kind}");
        let looks = repo.rows(Some(Kind::Files), None)?;
        waiting.push([looks[1].tries, looks[0].tries]);
        let data = repo.inspect(run.ticket.id, false)?;
        let retry = matches!(kind, "transport" | "timeout");
        let stages = if retry { "prior_attempts" } else { "stages" };
        check_fault(&data[stages], kind)?;
        if retry {
            let [waiting, left] = &repo.unfinished()?[..] else {
                bail!("lost a hunt after {kind}")
            };
            assert_eq!((waiting.id, waiting.after_ms), (1, u64::MAX));
            assert_eq!(left.id, run.ticket.id);
            assert_eq!(left.cut_offs, 1 + u32::from(kind == "timeout"));
            wake(&repo)?;
        } else {
            repo.write("UPDATE line SET after_ms = 0", [])?;
        }
    }
    let in_turn = [[1, 0], [1, 1], [2, 1], [2, 1]];
    assert_eq!(waiting, in_turn, "a look without an answer is lost");
    let mut recover_team = Team {
        model: RecoverNext {
            case,
            calls: 0,
            hunter: String::new(),
        },
        sandbox: Disposable::new(case)?,
    };
    let next = ctl.round(&mut recover_team)?.context("no next job")?;
    assert_eq!(repo.inspect(4, false)?["outcome"], "written");
    let hunter = &recover_team.model.hunter;
    assert_eq!(
        next.outcome,
        Outcome::Ready,
        "next job stalled with {hunter}"
    );
    Ok(())
}

fn check_fault(stages: &Value, kind: &str) -> Result<()> {
    let stage = stages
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
                    json!({
                        "finding":{
                            "title": "clampToMaximum returns the larger input",
                            "probe": self.case.probe
                        }
                    })
                }
                1 | 2 | 4 | 5 => json!({"approve": true}),
                3 => self.case.fix(),
                _ => bail!("unexpected call"),
            };
            let answer = pair::answer(&merge_payload(&request)?, answer);
            self.calls += 1;
            Ok(json!({
                "usage": {"input_tokens": 100, "output_tokens": 20},
                "choices": [{"finish_reason": "stop", "message": {"content": answer.to_string()}}]
            }))
        })
    }
}

pub(super) fn queue_replay() -> Result<()> {
    side_by_side(true)?;
    side_by_side(false)?;
    taken_while_planned()
}

fn taken_while_planned() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Python))?;
    let pick = || controller(&repo, &mut |_| {}).pick(&mut Held::new(), MODELS);
    assert!(pick()?.is_some(), "nothing to look at");
    report(&repo, "a limit is not kept", None, None)?;
    let left = report(&repo, "a limit is lost", None, None)?["id"].as_u64();
    let (_, first) = repo.first(repo.discover(None)?, MODELS)?;
    let first = first.context("nothing waits")?.1.id;
    let task = std::thread::scope(|scope| {
        let pick = repo.store().change(|db| {
            let pick = scope.spawn(pick);
            std::thread::sleep(MOMENT * 2);
            take(db, first, 1, now_ms()?)?;
            Ok(pick)
        })?;
        pick.join().expect("no plan")
    })?;
    let run = repo.inspect(task.context("no work")?.run, false)?;
    assert_ne!(left, Some(first));
    assert_eq!(run["run"]["row"].as_u64(), left, "took what another has");
    Ok(())
}

fn side_by_side(is_learning: bool) -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Python);
    let repo = init(dir.path(), case)?;
    for name in ["second.py", "third.py"] {
        fs::write(dir.path().join(name), case.source)?;
        repo.git(&["add", name])?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, json!({"learning": is_learning}).to_string())?;
    repo.policy(Some(&policy))?;
    crate::delivery::preflight(&repo)?;
    report(&repo, "a limit is not kept", None, None)?;
    let lease = repo.lease(Duration::ZERO)?;
    assert!(repo.running()?);
    assert!(repo.lease(Duration::ZERO).is_err(), "two owners");
    let (tx, rx) = mpsc::sync_channel(WORKERS);
    let mut releases = vec![];
    let mut held = Held::new();
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = vec![];
        for _ in 0..WORKERS {
            let (release, gate) = mpsc::sync_channel(1);
            let worker = Wait(tx.clone(), gate);
            releases.push(release);
            let task = controller(&repo, &mut |_| {}).pick(&mut held, worker.models())?;
            let task = task.context("no work")?;
            let work = |mut worker| controller(&repo, &mut |_| {}).work(task, &mut worker);
            jobs.push(scope.spawn(move || work(worker)));
        }
        let mut files = BTreeSet::new();
        for _ in 0..WORKERS {
            files.insert(rx.recv_timeout(QUEUE_TIMEOUT)?);
        }
        assert_eq!(files.len(), WORKERS, "one file hunted twice at once");
        let hunts = repo.working()?;
        assert_eq!(hunts.len(), WORKERS, "duplicate or stalled assignment");
        for (starts, is_learning, is_taken) in [
            (json!({"judge": {"glm-5.3": [8, 10]}}), is_learning, true),
            (json!({}), !is_learning, false),
        ] {
            let rules = json!({"learning": is_learning, "starts": starts});
            fs::write(&policy, rules.to_string())?;
            let taken = repo.policy(Some(&policy)).is_ok();
            assert_eq!(taken, is_taken, "with runs at work: {rules}");
        }
        for go in releases {
            go.send(())?;
        }
        for job in jobs {
            let ended = job.join().expect("stopped")?.break_value();
            let end = ended.map(|run| run.outcome);
            assert_eq!(end, Some(Outcome::NoFinding), "failed completion");
        }
        Ok(())
    })?;
    drop(lease);
    assert!(!repo.running()?);
    assert!(repo.working()?.is_empty());
    assert!(repo.recent()?.len() == WORKERS, "leaked jobs");
    let told = reports(&repo, None)?;
    let runs = told[0]["runs"].as_array().context("missing runs")?;
    assert_eq!(runs.len(), 1, "several took the same report at once");
    Ok(())
}

struct Wait(mpsc::SyncSender<String>, mpsc::Receiver<()>);
impl Workers for Wait {
    fn models(&self) -> &'static [&'static str] {
        &["one", "two"]
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        _: &Snapshot,
        _: &mut symbiote_engine::Sheet,
    ) -> Result<Reply> {
        match step {
            Step::Baseline => Ok(Reply::Baseline),
            Step::Find | Step::Hunt => {
                let is_placed = matches!(step, Step::Hunt);
                let place = if is_placed { &plan.target } else { "nowhere" };
                self.0.send(place.to_owned())?;
                self.1.recv_timeout(QUEUE_TIMEOUT)?;
                Ok(if is_placed {
                    Reply::Hunt(None)
                } else {
                    let basis = plan.basis.as_ref().context("no rule")?;
                    Reply::Rows(vec![(basis.rows[0].id, vec![])])
                })
            }
            _ => bail!("unexpected step"),
        }
    }
}
