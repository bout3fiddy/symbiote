use super::*;

const ARGUMENTS: &str = "(a: number, b: number)";

pub(super) fn ucb_memory_guards_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let other_src = "export const f1 = (a: number, b: number) => Math.max(a, b)\n\
        export const f2 = (a: number, b: number) => Math.max(a, b)\n\
        export const f3 = (a: number, b: number) => Math.max(a, b)\n\
        export const f4 = (a: number, b: number) => Math.max(a, b)\n";
    fs::write(dir.path().join("other.ts"), other_src)?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"areas":[{"path":"other.ts","weight":3}]}"#)?;
    repo.policy(Some(&policy))?;
    let mut team = Team {
        model: EpisodicModel {
            phase: 0,
            turn: 0,
            saw_inkling: false,
        },
        sandbox: Disposable::new(case)?,
    };
    let r1 = run_phase(&repo, 0, &mut team)?;
    assert!(r1.outcome == Outcome::Landed);
    assert!(r1.ticket.target == "other.ts");
    assert!(team.model.saw_inkling, "phase 0 failed: {:?}", r1.outcome);
    assert_eq!(team.sandbox.trips, 4, "a repeated patch was tried again");

    check_first(&repo)?;
    fs::write(
        &policy,
        r#"{"include":["other.ts"],"areas":[{"path":"other.ts","weight":3}]}"#,
    )?;
    repo.policy(Some(&policy))?;
    let r2 = run_phase(&repo, 1, &mut team)?;
    assert!(
        r2.outcome == Outcome::Refuted,
        "phase 1 not refuted: {:?}",
        r2.outcome
    );
    for phase in 2..=4 {
        let r = run_phase(&repo, phase, &mut team)?;
        assert!(
            r.outcome == Outcome::Landed,
            "phase {phase} did not land: {:?}",
            r.outcome
        );
    }

    check_guards(&repo, &team)
}

fn run_phase(
    repo: &Repo,
    phase: usize,
    team: &mut Team<EpisodicModel, Disposable>,
) -> Result<symbiote_engine::Record> {
    team.model.phase = phase;
    team.model.turn = 0;
    Controller {
        repo,
        options: Options {
            rounds_per_day: 20,
            runtime: Some(Runtime::Bun),
            auto_land: true,
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(team)?
    .context("missing round")
}

fn check_first(repo: &Repo) -> Result<()> {
    let report = repo.report(16)?;
    let inkling_est = report["models"]["thinkingmachines/inkling-2-mini"]["estimated_usd"]
        .as_f64()
        .context("missing inkling cost")?;
    assert!(
        (inkling_est * 1e9 - 1515.0).abs() < 1e-6,
        "inkling pricing mismatch: {inkling_est}"
    );
    let st = repo.state()?;
    let after_self_merge = repo.plan(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        &st.revision,
        st.cursor,
    )?;
    assert!(
        !after_self_merge.advice.changed,
        "self-merge was treated as external change: {:?}",
        after_self_merge.advice
    );

    Ok(())
}

fn check_guards(repo: &Repo, team: &Team<EpisodicModel, Disposable>) -> Result<()> {
    let (hb, hg) = team.hunters();
    let st = repo.state()?;
    let plan = repo.plan_with_hunters(
        repo.discover(Some(Runtime::Bun))?,
        Runtime::Bun,
        &st.revision,
        st.cursor,
        (hb, hg),
        symbiote_engine::now_ms()?,
    )?;
    assert!(plan.guards.len() == 4);
    assert!(plan.advice.fixed_here.len() == 4);
    assert!(plan.advice.covered_rules.len() == 4);
    assert!(
        plan.advice
            .refuted_claims
            .iter()
            .any(|n| n.title == "false alarm"
                && n.reason.as_deref() == Some("not a bug | not a bug")),
        "episodic memory or >3 guards cap failed: guards={} advice={:?}",
        plan.guards.len(),
        plan.advice
    );

    Ok(())
}

struct EpisodicModel {
    phase: usize,
    turn: usize,
    saw_inkling: bool,
}

impl Model for EpisodicModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let model = q["model"].as_str().context("missing model")?;
            let turn = self.turn;
            self.turn += 1;
            let usage = json!({
                "input_tokens":12,"input_tokens_details":{"cached_tokens":4},"output_tokens":9
            });
            let answer = match self.phase {
                0 => self.initial(turn, model)?,
                1 => match turn {
                    0 => json!({"finding":{"title":"false alarm","probe":probe(2)}}),
                    1 | 2 => json!({"approve":false,"reason":"ambiguous","summary":"not a bug"}),
                    _ => bail!("unexpected phase 1 turn {turn}"),
                },
                n @ 2..=4 => {
                    let k = n;
                    match turn {
                        0 => {
                            json!({
                                "finding":{"title":format!("f{k} returns max"),"probe":probe(k)}
                            })
                        }
                        1 | 2 | 4 | 5 => json!({"approve":true,"reason":"supported"}),
                        3 => {
                            let line = |body| format!("const f{k} = {ARGUMENTS} => {body}");
                            let (before, after) = (line("Math.max(a, b)"), line("Math.min(a, b)"));
                            edits(&[["other.ts", &before, &after]])
                        }
                        _ => bail!("unexpected phase {n} turn {turn}"),
                    }
                }
                _ => bail!("unexpected phase"),
            };
            Ok(metered_response(answer, usage))
        })
    }
}

fn probe(n: usize) -> String {
    format!(
        "import {{ test, expect }} from 'bun:test'\n\
            import {{ f{n} }} from './other'\n\
            test('f{n}', () => expect(f{n}(12, 9)).toBe(9))"
    )
}

impl EpisodicModel {
    fn initial(&mut self, turn: usize, model: &str) -> Result<Value> {
        Ok(match turn {
            0 => {
                assert!(
                    model == "amazon/ergo",
                    "weighted cold start hunter mismatch: {model}"
                );
                json!({"finding":{"title":"f1 returns max","probe":probe(1)}})
            }
            1 | 2 => json!({"approve":true,"reason":"supported"}),
            3..=6 => edits(&[[
                "other.ts",
                "const f1 = (a: number, b: number) => Math.max(a, b)",
                "const f1 = (a: number, b: number) => Math.max(a, b + 1)",
            ]]),
            7 => {
                assert!(model == "glm-5.3", "retry fixer mismatch: {model}");
                edits(&[[
                    "other.ts",
                    "const f1 = (a: number, b: number) => Math.max(a, b)",
                    "const f1 = (a: number, b: number) => Math.min(a, b)",
                ]])
            }
            8 => {
                assert!(
                    model == "moonshotai/kimi-k3.1-pro",
                    "reviewer 1 mismatch: {model}"
                );
                json!({"approve":true,"reason":"supported","summary":"fixes f1"})
            }
            9 => {
                assert!(
                    model == "deepseek/deepseek-v4.1-flash-1214",
                    "reviewer 2 mismatch: {model}"
                );
                json!({"approve":false,"reason":"ambiguous","summary":"check f1"})
            }
            10 => {
                assert!(
                    model == "thinkingmachines/inkling-2-mini",
                    "5th family tie-breaker mismatch: {model}"
                );
                self.saw_inkling = true;
                json!({"approve":true,"reason":"supported","summary":"confirmed f1"})
            }
            _ => bail!("unexpected phase 0 turn {turn}"),
        })
    }
}
