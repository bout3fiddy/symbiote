use super::*;

pub(super) fn interrupted_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    for at in [Action::Prove, Action::Judge, Action::Verify] {
        for restart in [false, true] {
            let dir = tempdir()?;
            let repo = init(dir.path(), case)?;
            for attempts in 1..=2 {
                interrupt(&repo, case, at, restart)?;
                let state = repo.state()?;
                assert!(state.jobs.is_empty());
                assert_eq!(state.proven.len(), 1, "{at:?} lost its bug");
                assert_eq!(state.proven[0].id, attempts);
                assert_eq!(u64::from(state.proven[0].attempts), attempts);
            }
            let actions = finish(&repo, case)?;
            assert_eq!(actions.first(), Some(&Action::Prove), "{at:?} hunted again");
            assert!(!actions.contains(&Action::Hunt));
            assert!(repo.state()?.proven.is_empty());
        }
    }
    Ok(())
}

fn interrupt(repo: &Repo, case: Sample, at: Action, restart: bool) -> Result<()> {
    let mut ctl = Controller {
        repo,
        options: Options {
            github: Some(crate::delivery::preflight(repo)?),
            ..options()
        },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut Interrupt {
        inner: Team {
            model: AnyStage(case),
            sandbox: Disposable::new(case)?,
        },
        restart: restart.then_some(repo),
        at,
    });
    assert_eq!(run.is_err(), restart);
    if let Ok(run) = run {
        assert!(run.is_some_and(|run| run.outcome == Outcome::Interrupted));
    }
    Ok(())
}

fn finish(repo: &Repo, case: Sample) -> Result<Vec<Action>> {
    let mut actions = Vec::new();
    let mut team = Team {
        model: AnyStage(case),
        sandbox: Disposable::new(case)?,
    };
    let run = Controller {
        repo,
        options: Options {
            github: Some(crate::delivery::preflight(repo)?),
            ..options()
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team)?
    .context("missing resumed run")?;
    assert!(run.outcome == Outcome::Ready);
    Ok(actions)
}

struct Interrupt<'a> {
    inner: Team<AnyStage, Disposable>,
    restart: Option<&'a Repo>,
    at: Action,
}

impl Workers for Interrupt<'_> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        meter: &mut symbiote_engine::Meter,
    ) -> Result<Reply> {
        if step.action() != Some(self.at) {
            return self.inner.execute(step, plan, snapshot, meter);
        }
        if let Some(repo) = self.restart {
            assert_eq!(repo.recover_workers()?.len(), 1);
        }
        bail!("interrupted")
    }
}

struct AnyStage(Sample);
impl Model for AnyStage {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let stage = q["messages"].to_string();
            Ok(response(if stage.contains("Fix ONLY the single proven") {
                json!({"before":self.0.before,"after":self.0.after})
            } else if stage.contains("SKEPTICAL REFUTATION") || stage.contains("RAW PROPOSED") {
                json!({"approve":true,"reason":"supported"})
            } else {
                json!({"finding":{"title":"upper bound","probe":self.0.probe}})
            }))
        })
    }
}

pub(super) fn search_dynamic_proven_replay() -> Result<()> {
    assert!(!symbiote_engine::probe_isolates_suite(
        Runtime::Bun,
        "mock.module('react', () => ({}))"
    ));
    assert!(
        symbiote_engine::probe_isolates_suite(Runtime::Bun, "expect(1).toBe(1)"),
        "probe isolation check broken"
    );
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        source: "import { helperClamp } from './helper'\n\
            export const clampToMaximum = (n: number, limit: number) => \
            helperClamp(n, limit)\n",
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(
        dir.path().join("helper.ts"),
        "export const helperClamp = (n: number, limit: number) => Math.max(n, limit)\n",
    )?;
    repo.git(&["add", "helper.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "helper"])?;
    fs::write(
        dir.path().join("range.ts"),
        "import { helperClamp } from './helper'\n\
            export const clampToMaximum = (n: number, limit: number) => \
            {\n    return helperClamp(n, limit)\n}\n",
    )?;
    repo.git(&["add", "range.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "target"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"max_files":6,"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    let mut team1 = Team {
        model: DynamicModel {
            turn: 0,
            probe: case.probe.into(),
            fail_first_round: true,
        },
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let failed = ctl.round(&mut team1)?.context("missing proven-fail run")?;
    assert!(failed.outcome == Outcome::NoRepair);
    assert!(
        repo.state()?.proven.len() == 1,
        "proven bug not retained: {:?} {:?}",
        failed.outcome,
        repo.state()?.proven
    );

    resume(&repo, case)
}

fn resume(repo: &Repo, case: Sample) -> Result<()> {
    let mut actions = Vec::new();
    let mut team2 = Team {
        model: DynamicModel {
            turn: 0,
            probe: case.probe.into(),
            fail_first_round: false,
        },
        sandbox: Disposable::new(case)?,
    };
    let resumed = Controller {
        repo,
        options: options(),
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team2)?
    .context("missing resumed run")?;
    assert!(resumed.outcome == Outcome::Ready);
    assert!(!actions.contains(&Action::Hunt));
    assert!(
        repo.state()?.proven.is_empty(),
        "proven resume failed: {:?} {:?} {:?}",
        resumed.outcome,
        actions,
        repo.state()?.proven
    );
    let review = repo.review(resumed.ticket.id)?;
    let files = review["files"].as_array().context("missing review files")?;
    assert!(files.iter().any(|f| f == "helper.ts"));
    assert!(
        !files.iter().any(|f| f == "range.ts"),
        "expected dynamic helper-only edit without slot 0 mutation: {files:?}"
    );

    Ok(())
}
struct DynamicModel {
    turn: usize,
    probe: String,
    fail_first_round: bool,
}
impl Model for DynamicModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let messages = q["messages"].as_array().context("missing messages")?;
            let payload = merge_payload(&q)?;
            let catalog = payload["catalog"].as_array().context("missing catalog")?;
            let helper_slot = catalog
                .iter()
                .find(|entry| entry[1] == "helper.ts")
                .and_then(|entry| entry[0].as_u64())
                .context("missing helper.ts in catalog")?;
            let turn = self.turn;
            self.turn += 1;
            let answer = if self.fail_first_round {
                self.failed_search(messages, turn)?
            } else {
                match turn {
                    0 | 1 => {
                        assert!(
                            !payload["guidance"]["open_findings"]
                                .to_string()
                                .contains("helper uses max"),
                            "resumed proven bug poisoned open_findings with itself: {}",
                            payload["guidance"]["open_findings"]
                        );
                        json!({"approve":true,"reason":"supported"})
                    }
                    4 | 5 => json!({"approve":true,"reason":"supported"}),
                    2 => {
                        assert!(
                            q["model"] == "moonshotai/kimi-k3.1-pro",
                            "expected kimi on guards"
                        );
                        json!({
                            "files": [{
                                "catalog_slot": helper_slot,
                                "before": "Math.max",
                                "after": "Math.max.bind(null, 50)"
                            }]
                        })
                    }
                    3 => {
                        assert!(q["model"] == "moonshotai/kimi-k3.1-pro");
                        assert!(
                            payload["correction"]["quick_check"] == true,
                            "expected same-writer fast quick_check mend"
                        );
                        json!({
                            "files": [{
                                "catalog_slot": helper_slot,
                                "before": "Math.max",
                                "after": "Math.min"
                            }]
                        })
                    }
                    _ => bail!("unexpected resume-round turn {turn}"),
                }
            };
            Ok(response(answer))
        })
    }
}

impl DynamicModel {
    fn failed_search(&self, messages: &[Value], turn: usize) -> Result<Value> {
        Ok(match turn {
            0 => json!({"search":"Math.max"}),
            1 => {
                let hits = messages[4]["content"]
                    .as_str()
                    .context("missing search response")?;
                assert!(hits.contains("helper.ts"));
                assert!(hits.contains("Math.max"), "search missed helper.ts: {hits}");
                json!({"search":"Math.max"})
            }
            2 => {
                let err = messages[6]["content"]
                    .as_str()
                    .context("missing repeated search error")?;
                assert!(
                    err.contains("repeated search"),
                    "expected repeated search error: {err}"
                );
                json!({"finding":{"title":"helper uses max","probe":self.probe}})
            }
            3 | 4 => json!({"approve":true,"reason":"supported"}),
            5 | 6 => json!({"files":[{"catalog_slot":999,"before":"x","after":"y"}]}),
            _ => bail!("unexpected fail-round turn {turn}"),
        })
    }
}
