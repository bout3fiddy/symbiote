use super::*;

pub(super) fn interrupted_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    for (stages, verdict) in [
        ([Action::Prove, Action::Prove], "supported"),
        ([Action::Judge, Action::Judge], "supported"),
        ([Action::Repair, Action::Repair], ""),
        ([Action::Verify, Action::Verify], ""),
        ([Action::Repair, Action::Prove], ""),
    ] {
        for restart in [false, true] {
            let dir = tempdir()?;
            let repo = init(dir.path(), case)?;
            if !restart {
                queue(&repo, case)?;
            }
            for (attempts, at) in (1..).zip(stages) {
                interrupt(&repo, case, at, restart)?;
                let state = repo.state()?;
                assert!(state.jobs.is_empty());
                let left = state.sim_claims.iter().map(|lead| lead.target.as_str());
                assert!(left.eq((!restart).then_some("other")), "{at:?} queue");
                assert_eq!(state.proven.len(), 1, "{at:?} lost its bug");
                assert_eq!(state.proven[0].id, attempts);
                assert_eq!(u64::from(state.proven[0].attempts), attempts);
            }
            assert_eq!(finish(&repo, case, verdict, false)?.0, Outcome::Ready);
        }
    }
    use Action::{Judge, Prove, Repair, Review};
    use Outcome::{Duplicate, Refuted, Unproven};
    for (at, is_fixed, verdict, outcome, last) in [
        (Judge, true, "", Unproven, Prove),
        (Judge, false, "duplicate", Duplicate, Judge),
        (Judge, false, "invalid_probe", Unproven, Judge),
        (Repair, false, "invalid_probe", Unproven, Review),
        (Repair, false, "wrong_behavior", Refuted, Review),
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        interrupt(&repo, case, at, false)?;
        if is_fixed {
            let source = case.source.replace(case.before, case.after);
            fs::write(dir.path().join(case.path), source)?;
            repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "fixed"])?;
        }
        assert_eq!(finish(&repo, case, verdict, false)?, (outcome, last));
        let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)?;
        let told = plan.advice.refuted_claims.first();
        let why = told.and_then(|claim| claim.reason.as_deref());
        assert_eq!(why, (outcome == Refuted).then_some(verdict));
    }
    outgrown_probe(case)?;
    costly_bug(case)?;
    kept_side(case)?;
    unsigned_verdict(case)
}

fn queue(repo: &Repo, case: Sample) -> Result<()> {
    let claim = json!({"title":"limit","probe":case.probe});
    let _lock = repo.lock()?;
    let mut state = repo.state()?;
    for (seed, target) in [(7, case.path), (8, "other")] {
        let lead = json!({"seed":seed,"steps":1,"runtime":"bun","target":target,"claim":claim});
        state.push_sim_claim(serde_json::from_value(lead)?);
    }
    repo.save(&state)
}

fn kept_side(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    interrupt(&repo, case, Action::Repair, false)?;
    let mut origin = repo.inspect(1, false)?;
    origin["trial"] = json!({"trial":repairs::TRIAL.name,"side":"a","hunter":null});
    fs::write(repo.state_dir.join("runs/1.json"), origin.to_string())?;
    assert_eq!(finish(&repo, case, "supported", false)?.0, Outcome::Ready);
    let run = repo.inspect(2, false)?;
    assert_eq!(run["trial"], origin["trial"], "a run changed sides");
    Ok(())
}

fn costly_bug(case: Sample) -> Result<()> {
    let wrong = Sample {
        after: "Math.max.bind(null, 50)",
        ..case
    };
    let limit = symbiote_engine::BUG_NANO_USD_MAX;
    let charge = |meter: &mut Value, nano_usd: u64| {
        (meter["input_tokens"], meter["output_tokens"]) = (json!(1), json!(1));
        meter["estimated_nano_usd"] = json!(nano_usd);
    };
    for (spent, first, repairs) in [
        (0, Action::Prove, 3),
        (limit - 1, Action::Prove, 1),
        (limit, Action::Hunt, 1),
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        interrupt(&repo, case, Action::Repair, false)?;
        let mut run = repo.inspect(1, false)?;
        let other = json!("0".repeat(64));
        for (id, bug, bill) in [(2, other, limit), (1, run["fingerprint"].clone(), spent)] {
            (run["run"]["id"], run["fingerprint"]) = (json!(id), bug);
            run["prior_attempts"] = json!([run["stages"][1]]);
            charge(&mut run["stages"][0]["meter"]["calls"][0], bill / 2);
            charge(&mut run["prior_attempts"][0]["meter"], bill - bill / 2);
            let path = format!("runs/{id}.json");
            fs::write(repo.state_dir.join(path), run.to_string())?;
        }
        let mut state = repo.state()?;
        state.sequence = 2;
        repo.save(&state)?;
        let (run, actions) = next_round(&repo, wrong, "supported")?;
        assert_eq!(run.outcome, Outcome::NoRepair);
        assert_eq!(actions.first(), Some(&first), "{spent} spent");
        let tries = actions.iter().filter(|action| **action == Action::Repair);
        assert_eq!(tries.count(), repairs, "{spent} spent: {actions:?}");
    }
    Ok(())
}

fn outgrown_probe(case: Sample) -> Result<()> {
    let wrong = Sample {
        after: "Math.max.bind(null, 50)",
        ..case
    };
    let first = Sample {
        probe: r#"import { test, expect } from "bun:test"
import { clampToMaximum } from "./range"
test("limit", () => expect(clampToMaximum(12, 9)).toBe(9))
test("control", () => expect(clampToMaximum(0, 0)).toBe(0))"#,
        ..wrong
    };
    for (next, verdict, expected) in [
        (wrong, "supported", (Outcome::NoRepair, Action::Repair)),
        (case, "wrong_behavior", (Outcome::Refuted, Action::Judge)),
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), first)?;
        let run = stopped(&repo, first, Action::Land, None, None)?.context("missing run")?;
        assert_eq!(run.outcome, Outcome::NoRepair);
        let source = case.source.replace("limit)\n", "limit) || 1\n");
        fs::write(dir.path().join(case.path), source)?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "zero"])?;
        interrupt(&repo, case, Action::Hunt, false)?;
        assert_eq!(
            repo.state()?.proven[0].attempts,
            5,
            "mending never runs out"
        );
        assert_eq!(finish(&repo, next, verdict, true)?, expected);
        if expected.0 == Outcome::NoRepair {
            assert_eq!(finish(&repo, case, "", false)?.0, Outcome::Ready);
        }
    }
    Ok(())
}

fn unsigned_verdict(case: Sample) -> Result<()> {
    for (at, unsigned) in [
        (Action::Repair, Action::Judge),
        (Action::Land, Action::Judge),
        (Action::Land, Action::Review),
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let run = stopped(&repo, case, at, None, Some(unsigned))?.context("missing run")?;
        let is_resumed = run.outcome == Outcome::Interrupted;
        assert_eq!(is_resumed, at == Action::Repair);
        if is_resumed {
            assert_eq!(finish(&repo, case, "supported", false)?.0, Outcome::Ready);
        }
        let mut state = repo.state()?;
        assert!(state.delivery.take().is_some());
        repo.save(&state)?;
        let refusal = repo.review(state.sequence).err();
        let refusal = refusal.map(|error| error.root_cause().to_string());
        let expected = (!is_resumed).then_some("panel incomplete");
        assert_eq!(refusal.as_deref(), expected, "{unsigned:?}");
    }
    Ok(())
}

fn stopped(
    repo: &Repo,
    case: Sample,
    at: Action,
    restart: Option<&Repo>,
    unsigned: Option<Action>,
) -> Result<Option<symbiote_engine::Record>> {
    Controller {
        repo,
        options: Options {
            delivery: Some(crate::delivery::preflight(repo)?),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(&mut Interrupt {
        inner: Team {
            model: AnyStage(case, "supported"),
            sandbox: Disposable::new(case)?,
        },
        restart,
        at,
        unsigned,
    })
}

fn interrupt(repo: &Repo, case: Sample, at: Action, restart: bool) -> Result<()> {
    let run = stopped(repo, case, at, restart.then_some(repo), None);
    assert_eq!(run.is_err(), restart);
    if let Ok(run) = run {
        assert!(run.is_some_and(|run| run.outcome == Outcome::Interrupted));
    }
    Ok(())
}

fn finish(
    repo: &Repo,
    case: Sample,
    verdict: &'static str,
    is_mended: bool,
) -> Result<(Outcome, Action)> {
    let mut state = repo.state()?;
    state.changes = vec![case.path.to_owned()];
    state.changes_break.clone_from(&state.changes);
    let waiting = (state.changes.clone(), state.changes_break.clone());
    repo.save(&state)?;
    let (run, actions) = next_round(repo, case, verdict)?;
    assert_eq!(actions.first(), Some(&Action::Prove));
    assert_eq!(actions.contains(&Action::Hunt), is_mended, "{actions:?}");
    let state = repo.state()?;
    let still = (state.changes, state.changes_break);
    assert_eq!(still, waiting, "a run without a hunt crossed its file off");
    let known = state.proven;
    let is_open = run.outcome == Outcome::NoRepair;
    assert_eq!(known.len(), usize::from(is_open), "known bug never settles");
    assert!(known.iter().all(|bug| bug.attempts == 4), "{known:?}");
    Ok((run.outcome, *actions.last().context("no stage ran")?))
}

fn next_round(
    repo: &Repo,
    case: Sample,
    verdict: &'static str,
) -> Result<(symbiote_engine::Record, Vec<Action>)> {
    let mut actions = Vec::new();
    let mut team = Team {
        model: AnyStage(case, verdict),
        sandbox: Disposable::new(case)?,
    };
    let run = Controller {
        repo,
        options: Options {
            delivery: Some(crate::delivery::preflight(repo)?),
            trial: Some(repairs::TRIAL),
            ..options()
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action)
            }
        },
    }
    .round(&mut team)?
    .context("missing next run")?;
    Ok((run, actions))
}

struct Interrupt<'a> {
    inner: Team<AnyStage, Disposable>,
    restart: Option<&'a Repo>,
    at: Action,
    unsigned: Option<Action>,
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
            let reply = self.inner.execute(step, plan, snapshot, meter);
            let (action, votes) = match &mut meter.reviewed {
                Some(done) => (Some(Action::Review), &mut done.1.calls),
                None => (step.action(), &mut meter.calls),
            };
            if action == self.unsigned {
                votes.pop();
            }
            return reply;
        }
        if let Some(repo) = self.restart {
            assert_eq!(repo.recover_workers()?.len(), 1);
        }
        bail!("interrupted")
    }
}

pub(super) struct AnyStage(pub(super) Sample, pub(super) &'static str);
impl Model for AnyStage {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let stage = q["messages"].to_string();
            if stage.contains("Fix ONLY the single proven") {
                let usage = json!({"input_tokens":10,"output_tokens":5});
                return Ok(metered_response(self.0.fix(), usage));
            }
            Ok(response(if stage.contains("SKEPTICAL REFUTATION") {
                assert_ne!(self.1, "", "approved bug judged again");
                json!({"approve":self.1 == "supported","reason":self.1})
            } else if stage.contains("RAW PROPOSED") {
                let reason = Some(self.1).filter(|v| !matches!(*v, "" | "supported"));
                json!({"approve":reason.is_none(),"reason":reason.unwrap_or("supported")})
            } else {
                let is_mend = stage.contains("did not produce a deterministic assertion");
                assert!(!is_mend || q["model"] == "amazon/ergo", "{}", q["model"]);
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
    let known = repo.state()?.proven;
    assert_eq!(known.len(), 1, "proven bug not retained");
    assert_eq!(known[0].attempts, 4);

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
            let turn = self.turn;
            self.turn += 1;
            let answer = if self.fail_first_round {
                self.failed_search(messages, turn)?
            } else {
                match turn {
                    2 | 3 => json!({"approve":true,"reason":"supported"}),
                    0 => {
                        assert!(
                            !payload["guidance"]["open_findings"]
                                .to_string()
                                .contains("helper uses max"),
                            "resumed proven bug poisoned open_findings with itself: {}",
                            payload["guidance"]["open_findings"]
                        );
                        let earlier = &payload["correction"]["earlier_failures"];
                        assert_eq!(earlier.as_array().map(Vec::len), Some(2), "{earlier}");
                        let trial = earlier[1].to_string();
                        assert!(
                            trial.contains("Expected"),
                            "lost why the trial failed: {trial}"
                        );
                        assert_eq!(payload["judge_reasons"], json!(["mechanism holds"]));
                        assert_eq!(q["model"], "amazon/ergo");
                        edits(&[["helper.ts", "Math.max", "Math.max.bind(null, 50)"]])
                    }
                    1 => {
                        repairs::corrected(&q, "Math.max.bind(null, 50)", "\"probe\":")?;
                        edits(&[["helper.ts", "Math.max", "Math.min"]])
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
            3 => json!({"approve":true,"reason":"supported","summary":"mechanism holds"}),
            4..=23 => edits(&[["missing.ts", "x", "y"]]),
            24 => edits(&[["helper.ts", "Math.max", "Math.max.bind(null, 50)"]]),
            _ => bail!("unexpected fail-round turn {turn}"),
        })
    }
}
