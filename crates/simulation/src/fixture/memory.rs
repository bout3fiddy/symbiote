use super::*;
use symbiote_providers::catalog::{DEEPSEEK, GLM, KIMI};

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
            saw_third: false,
        },
        sandbox: Disposable::new(case)?,
    };
    let r1 = run_phase(&repo, 0, &mut team)?;
    assert_eq!(r1.outcome, Outcome::Landed, "turn {}", team.model.turn);
    assert!(r1.ticket.target == "other.ts");
    assert!(team.model.saw_third, "phase 0 failed: {:?}", r1.outcome);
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

    check_guards(&repo)
}

fn run_phase(
    repo: &Repo,
    phase: usize,
    team: &mut Team<EpisodicModel, Disposable>,
) -> Result<symbiote_engine::Record> {
    if phase != 1 {
        let case = Sample {
            path: "other.ts",
            ..sample(Runtime::Bun)
        };
        let other = probe(phase.max(1)).replace("12, 9)).toBe(9)", "-3, 9)).toBe(-3)");
        pair::balance(repo, case, &other)?;
    }
    team.model.phase = phase;
    team.model.turn = 0;
    let run = Controller {
        repo,
        options: Options {
            hunts_per_day: 20,
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(team)?;
    match run {
        Some(run) if run.outcome != Outcome::Ready => Ok(run),
        _ => land(repo, run),
    }
}

fn check_first(repo: &Repo) -> Result<()> {
    let report = repo.report(16)?;
    let third = report["models"][DEEPSEEK]["estimated_usd"]
        .as_f64()
        .context("missing cost of the third vote")?;
    assert!(
        (third * 1e9 - 3402.0).abs() < 1e-6,
        "third vote priced wrong: {third}"
    );
    Ok(())
}

fn check_guards(repo: &Repo) -> Result<()> {
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun)?;
    assert_eq!(plan.target, "other.ts");
    assert_eq!(plan.guards.len(), 8);
    assert_eq!(plan.advice.fixed_here.len(), 5);
    assert_eq!(plan.advice.covered_rules.len(), 5);
    for nr in 1..=4 {
        assert!(
            plan.advice
                .fixed_here
                .contains(&format!("f{nr} returns max"))
        );
    }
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
    saw_third: bool,
}

impl Model for EpisodicModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let model = q["model"].as_str().context("missing model")?;
            let turn = self.turn;
            self.turn += 1;
            if self.phase == 0 && turn >= 6 {
                let asked = merge_payload(&q)?;
                let asked = asked["instructions"].as_str().context("no question")?;
                let due = [
                    "works less well with it?",
                    "still happen with this patch?",
                    "ADVERSARIAL CHECKLIST",
                ];
                let due = due.get(turn - 6).context("too many reviewers")?;
                assert!(asked.contains(due), "question for another seat: {turn}");
            }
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
                        1 | 2 | 4..=6 => json!({"approve":true,"reason":"supported"}),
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
            let mut answer = pair::answer(&merge_payload(&q)?, answer);
            if answer["edits"].is_array() {
                for bug in answer["bugs"].as_array_mut().context("missing members")? {
                    bug["invariant"] = Value::Null;
                }
            }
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
            3..=4 => edits(&[[
                "other.ts",
                "const f1 = (a: number, b: number) => Math.max(a, b)",
                "const f1 = (a: number, b: number) => Math.max(a, b + 1)",
            ]]),
            5 => {
                assert_eq!(model, "amazon/ergo", "the writer changed");
                edits(&[[
                    "other.ts",
                    "const f1 = (a: number, b: number) => Math.max(a, b)",
                    "const f1 = (a: number, b: number) => Math.min(a, b)",
                ]])
            }
            6 => {
                assert_eq!(model, GLM, "wrong reviewer");
                json!({"approve":true,"reason":"supported","summary":"fixes f1"})
            }
            7 => {
                assert_eq!(model, KIMI, "wrong reviewer");
                json!({"approve":false,"reason":"ambiguous","summary":"check f1"})
            }
            8 => {
                assert_eq!(model, DEEPSEEK, "wrong tie-breaker");
                self.saw_third = true;
                json!({"approve":true,"reason":"supported","summary":"confirmed f1"})
            }
            _ => bail!("unexpected phase 0 turn {turn}"),
        })
    }
}

struct Pressure;

static ARRIVED: AtomicUsize = AtomicUsize::new(0);
static TOGETHER: AtomicUsize = AtomicUsize::new(1);
static FREE_BYTES: AtomicUsize = AtomicUsize::new(usize::MAX);

impl Machine for Pressure {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-pressure-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        let free = FREE_BYTES.load(Ordering::SeqCst) as u64;
        (free, u64::MAX)
    }

    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return hardening::Shelf.call(args, input, kept, secs);
        }
        let count = TOGETHER.load(Ordering::SeqCst);
        let index = ARRIVED.fetch_add(1, Ordering::SeqCst);
        assert!(index < count);
        let ready = |_| {
            std::thread::sleep(Duration::from_millis(10));
            ARRIVED.load(Ordering::SeqCst) == count
        };
        assert!((0..3000).any(ready), "checks did not run together");
        let text = "symbiote:started\n";
        Ok(process::Ran {
            code: if count > 1 { process::KILLED } else { 0 },
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

pub(super) fn oom_backoff() -> Result<()> {
    use symbiote_providers::machine::check_slots;
    use symbiote_providers::sandbox::{Local, Unavailable};

    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    let plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let path = snapshot.path();
    fs::write(path.join(RUNNER), "")?;
    let home = Pressure.check_home()?;
    fs::create_dir(&home)?;
    let turns = symbiote_engine::check_turns()?;
    let wave = |count| {
        TOGETHER.store(count, Ordering::SeqCst);
        ARRIVED.store(0, Ordering::SeqCst);
        std::thread::scope(|scope| {
            for _ in 0..count {
                scope.spawn(|| {
                    let output = Local(&Pressure).run(&plan, path);
                    if count == 1 {
                        output.expect("a lone check");
                    } else {
                        let error = output.expect_err("an overloaded machine");
                        let why = error.downcast_ref::<Unavailable>().expect("a fault");
                        assert_eq!(why.0, "machine_out_of_memory");
                    }
                });
            }
        });
        assert_eq!(ARRIVED.load(Ordering::SeqCst), count);
    };
    assert_eq!(check_slots(&Pressure)?, turns);
    let mut cap = turns;
    while cap > 1 {
        wave(cap);
        cap = cap.div_ceil(2);
        assert_eq!(check_slots(&Pressure)?, cap, "backed off twice in one wave");
    }
    assert_eq!(check_slots(&Pressure)?, 1, "refilled after repeated OOM");
    FREE_BYTES.store(0, Ordering::SeqCst);
    for _ in 0..4 {
        wave(1);
        assert_eq!(check_slots(&Pressure)?, 1);
    }
    FREE_BYTES.store(usize::MAX, Ordering::SeqCst);
    for cap in 1..turns {
        for _ in 0..4 * cap {
            assert_eq!(check_slots(&Pressure)?, cap);
            wave(1);
        }
        assert_eq!(check_slots(&Pressure)?, cap + 1);
    }
    assert_eq!(check_slots(&Pressure)?, turns);
    fs::remove_dir_all(home)?;
    Ok(())
}
