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

fn machine_verb(verb: &str) -> process::Ran {
    assert!(!verb.is_empty());
    assert_ne!(verb, "check");
    let text = match verb {
        "free" => "99000000000\n",
        _ => "",
    };
    process::Ran {
        code: 0,
        size: text.len(),
        head: text.into(),
        tail: vec![],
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
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return Ok(machine_verb(args[0]));
        }
        let count = TOGETHER.load(Ordering::SeqCst);
        let index = ARRIVED.fetch_add(1, Ordering::SeqCst);
        if index < count {
            let ready = |_| {
                std::thread::sleep(Duration::from_millis(10));
                ARRIVED.load(Ordering::SeqCst) >= count
            };
            assert!((0..3000).any(ready), "checks did not run together");
        }
        let text = "symbiote:started\n";
        Ok(process::Ran {
            code: if count > 1 || index >= count {
                process::KILLED
            } else {
                0
            },
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

struct OwnLimit;

static OWN_CALLS: AtomicUsize = AtomicUsize::new(0);

impl Machine for OwnLimit {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-own-limit-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        (u64::MAX, u64::MAX)
    }

    fn call(
        &self,
        args: &[&str],
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return Ok(machine_verb(args[0]));
        }
        let call = OWN_CALLS.fetch_add(1, Ordering::SeqCst);
        let bound = args.iter().find(|arg| arg.starts_with("SYMBIOTE_BYTES="));
        let (code, text) = match call {
            0 => {
                assert_eq!(bound, Some(&"SYMBIOTE_BYTES=8589934592"));
                (
                    process::KILLED,
                    "symbiote:started\n\nsymbiote:memory 1073741824 1073741824 1\n",
                )
            }
            1 => {
                assert_eq!(bound, None);
                (
                    0,
                    "symbiote:started\n\nsymbiote:memory 1073741824 1073741824 0\n",
                )
            }
            2 => {
                assert!(bound.is_some());
                (process::KILLED, "symbiote:started\n")
            }
            3 => {
                assert_eq!(bound, None);
                (0, "symbiote:started\n")
            }
            _ => bail!("unexpected own-limit call {call}"),
        };
        Ok(process::Ran {
            code,
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

fn peak_slots(home: &Path) -> Result<[u64; 4]> {
    let peaks = fs::read_dir(home)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("check-peaks-"))
        })
        .context("missing peaks file")?;
    let raw = symbiote_engine::bounded(&peaks, 64)?;
    assert_eq!(raw.len(), 32);
    assert!(peaks.starts_with(home));
    Ok(std::array::from_fn(|at| {
        u64::from_le_bytes(raw[at * 8..(at + 1) * 8].try_into().expect("peak"))
    }))
}

fn check_own_limit(plan: &Plan, path: &Path) -> Result<()> {
    use symbiote_providers::machine::check_slots;
    use symbiote_providers::sandbox::Local;

    let home = OwnLimit.check_home()?;
    fs::create_dir(&home)?;
    OWN_CALLS.store(0, Ordering::SeqCst);
    let before = check_slots(&OwnLimit, &plan.project)?;
    let output = Local(&OwnLimit, || false).run(plan, path)?;
    assert!(output.is_empty());
    assert_eq!(OWN_CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(check_slots(&OwnLimit, &plan.project)?, before);
    assert_eq!(peak_slots(&home)?, [0, 0, 7_650_410_496, 0]);
    let output = Local(&OwnLimit, || false).run(plan, path)?;
    assert!(output.is_empty());
    assert_eq!(OWN_CALLS.load(Ordering::SeqCst), 4);
    assert_eq!(check_slots(&OwnLimit, &plan.project)?, before);
    fs::remove_dir_all(home)?;
    Ok(())
}

struct SoloPlace;

static SOLO_CALLS: AtomicUsize = AtomicUsize::new(0);
static SOLO_BYTES: [std::sync::atomic::AtomicU64; 4] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

impl Machine for SoloPlace {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-solo-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        (10_737_418_240, 10_737_418_240)
    }

    fn call(
        &self,
        args: &[&str],
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return Ok(machine_verb(args[0]));
        }
        let call = SOLO_CALLS.fetch_add(1, Ordering::SeqCst);
        assert!(call < SOLO_BYTES.len());
        let place = args[1].rsplit('-').next().context("missing place")?;
        let lock = self.check_home()?.join(format!("check-{place}.lock"));
        let raw = symbiote_engine::bounded(&lock, 32)?;
        assert_eq!(raw.len(), 17);
        assert_eq!(raw[16], 1);
        let bytes = u64::from_le_bytes(raw[8..16].try_into().expect("bytes"));
        SOLO_BYTES[call].store(bytes, Ordering::SeqCst);
        let text = if call == 0 {
            "symbiote:started\n\nsymbiote:memory 1073741824 1073741824 0\n"
        } else {
            "symbiote:started\n"
        };
        Ok(process::Ran {
            code: 0,
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

fn check_solo(plan: &Plan, path: &Path) -> Result<()> {
    use symbiote_core::schedule::Reach;
    use symbiote_providers::sandbox::Local;

    let home = SoloPlace.check_home()?;
    fs::create_dir(&home)?;
    SOLO_CALLS.store(0, Ordering::SeqCst);
    for slot in &SOLO_BYTES {
        slot.store(0, Ordering::SeqCst);
    }
    let mut patient = plan.clone();
    patient.recipe = plan.recipe.patient();
    let mut local = Local(&SoloPlace, || false);
    for (current, reach) in [
        (plan, Reach::Named),
        (plan, Reach::Named),
        (&patient, Reach::Named),
        (&patient, Reach::Whole),
    ] {
        let output = local.run_for(current, path, reach)?;
        assert!(output.is_empty());
    }
    assert_eq!(SOLO_CALLS.load(Ordering::SeqCst), 4);
    let reserved: [u64; 4] = std::array::from_fn(|at| SOLO_BYTES[at].load(Ordering::SeqCst));
    assert_eq!(reserved[1], 1_342_177_280);
    assert_eq!(reserved[2], 10_200_547_328);
    assert_eq!(reserved[3], 5_100_273_664);
    fs::remove_dir_all(home)?;
    Ok(())
}

struct ProbePeak;

static REACH_CALLS: AtomicUsize = AtomicUsize::new(0);

impl Machine for ProbePeak {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-reach-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        (u64::MAX, u64::MAX)
    }

    fn call(
        &self,
        args: &[&str],
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return Ok(machine_verb(args[0]));
        }
        let text = match REACH_CALLS.fetch_add(1, Ordering::SeqCst) {
            0 => concat!(
                "symbiote:started\n",
                "SYMBIOTE_RESULT={\"stopped\":null,\"checks\":true,\"probes\":",
                "[{\"code\":1,\"output\":\"error: expect(1).toBe(2)\"},",
                "{\"code\":1,\"output\":\"error: expect(1).toBe(2)\"},",
                "{\"code\":1,\"output\":\"error: expect(1).toBe(2)\"}],",
                "\"timings\":[],\"guards\":[]}\n\n",
                "symbiote:memory 268435456 268435456 0\n"
            ),
            1 => concat!(
                "symbiote:started\n",
                "SEEDS={\"skipped\":true}\n\n",
                "symbiote:memory 536870912 536870912 0\n"
            ),
            call => bail!("unexpected reach call {call}"),
        };
        Ok(process::Ran {
            code: 0,
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

struct Ready(symbiote_providers::sandbox::Local);

impl Sandbox for Ready {
    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        self.0.run(plan, root)
    }

    fn run_for(
        &mut self,
        plan: &Plan,
        root: &Path,
        reach: symbiote_core::schedule::Reach,
    ) -> Result<Vec<u8>> {
        self.0.run_for(plan, root, reach)
    }

    fn machine(&self) -> &dyn Machine {
        self.0.machine()
    }
}

fn check_reach(plan: &Plan, snapshot: &symbiote_engine::Snapshot) -> Result<()> {
    use symbiote_core::schedule::Reach;
    use symbiote_core::{Claim, Reply, Slice, Step, Verdict};
    use symbiote_engine::{Sheet, Workers};
    use symbiote_providers::sandbox::Local;

    let project = plan.recipe.clone();
    let mut named = project.clone();
    named.checks = vec![vec!["bun".into(), "test".into(), "./a.test.ts".into()]];
    let mut empty = project.clone();
    empty.checks.clear();
    let patient = project.patient();
    for (base, ran, is_suite, expected) in [
        (&project, &project, false, Reach::Probe),
        (&project, &named, false, Reach::Probe),
        (&project, &named, true, Reach::Named),
        (&project, &empty, true, Reach::Named),
        (&project, &project, true, Reach::Whole),
        (&project, &patient, true, Reach::Whole),
        (&empty, &project, true, Reach::Named),
    ] {
        assert_eq!(symbiote_providers::reach(base, ran, is_suite), expected);
    }
    fs::remove_file(snapshot.path().join(RUNNER))?;
    let home = ProbePeak.check_home()?;
    fs::create_dir(&home)?;
    REACH_CALLS.store(0, Ordering::SeqCst);
    let claim = Claim {
        title: "probe".into(),
        probe: probe(1),
        ..Claim::default()
    };
    let mut sheet = Sheet::default();
    let reply = symbiote_providers::check_sandbox(
        &mut Local(&ProbePeak, || false),
        &Step::Prove(claim),
        plan,
        snapshot,
        &mut sheet,
    )?;
    assert!(matches!(reply, Reply::Prove(_)));
    let slice = Slice {
        first: 0,
        count: 4,
        command: Some(vec!["sim".into()]),
        undone: None,
    };
    let mut team = Team {
        model: EpisodicModel {
            phase: 0,
            turn: 0,
            saw_third: false,
        },
        sandbox: Ready(Local(&ProbePeak, || false)),
    };
    let reply = team.execute(&Step::Simulate(slice), plan, snapshot, &mut sheet)?;
    assert_eq!(reply, Reply::Simulate(Verdict::Skipped));
    assert_eq!(REACH_CALLS.load(Ordering::SeqCst), 2);
    let slots = peak_slots(&home)?;
    assert_eq!(slots[Reach::Probe as usize], 268_435_456);
    assert_eq!(slots[Reach::Named as usize], 0);
    assert_eq!(slots[Reach::Whole as usize], 0);
    assert_eq!(slots[Reach::Seeds as usize], 536_870_912);
    fs::remove_dir_all(home)?;
    Ok(())
}

fn check_reports() {
    use symbiote_providers::machine::{Used, report};

    let ran = |head: Vec<u8>, tail: Vec<u8>, size: usize| process::Ran {
        code: 0,
        head,
        tail,
        size,
    };
    let used = |held, own_oom| Some(Used { held, own_oom });
    let mut plain = ran(b"hello\n".into(), vec![], 6);
    assert_eq!(report(&mut plain, 64), None);
    assert_eq!((plain.head.as_slice(), plain.size), (&b"hello\n"[..], 6));

    let body = b"0123456789abcdef";
    let line = b"\nsymbiote:memory 100 200 0\n";
    let mut exact = ran([body.as_slice(), line].concat(), vec![], 16 + line.len());
    assert_eq!(report(&mut exact, 16), used(100, 0));
    assert_eq!((exact.head.as_slice(), exact.size), (&body[..], 16));

    let line = b"\nsymbiote:memory 300 400 1\n";
    let head = [body.as_slice(), &line[..10]].concat();
    let mut split = ran(head, line[10..].into(), 16 + line.len());
    assert_eq!(report(&mut split, 16), used(300, 1));
    assert_eq!((split.head.as_slice(), split.size), (&body[..], 16));
    assert!(split.tail.is_empty());

    let line = b"\nsymbiote:memory 500 600 0\n";
    let tail = [vec![b'b'; 128 - line.len()], line.into()].concat();
    let mut over = ran(vec![b'a'; 144], tail, 1000 + line.len());
    assert_eq!(report(&mut over, 16), used(500, 0));
    assert_eq!((over.head.as_slice(), over.size), (&[b'a'; 16][..], 1000));
    assert!(over.tail.is_empty());

    let raw: &[u8] = &[0xff, 0xfe, 0x00, 0x80];
    let line = b"\nsymbiote:memory 700 800 0\n";
    let mut bin = ran([raw, line].concat(), vec![], raw.len() + line.len());
    assert_eq!(report(&mut bin, 64), used(700, 0));
    assert_eq!((bin.head.as_slice(), bin.size), (raw, raw.len()));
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
    let slots = || check_slots(&Pressure, &plan.project).map(|slots| slots.any);
    let wave = |count| {
        TOGETHER.store(count, Ordering::SeqCst);
        ARRIVED.store(0, Ordering::SeqCst);
        std::thread::scope(|scope| {
            for _ in 0..count {
                scope.spawn(|| {
                    let output = Local(&Pressure, || false).run(&plan, path);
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
        let expected = count * (1 + usize::from(count > 1));
        assert_eq!(ARRIVED.load(Ordering::SeqCst), expected);
    };
    assert_eq!(slots()?, turns);
    let mut cap = turns;
    while cap > 1 {
        wave(cap);
        cap = cap.div_ceil(2);
        assert_eq!(slots()?, cap, "backed off twice in one wave");
    }
    assert_eq!(slots()?, 1, "refilled after repeated OOM");
    FREE_BYTES.store(0, Ordering::SeqCst);
    for _ in 0..4 {
        wave(1);
        assert_eq!(slots()?, 1);
    }
    FREE_BYTES.store(usize::MAX, Ordering::SeqCst);
    for cap in 1..turns {
        for _ in 0..4 * cap {
            assert_eq!(slots()?, cap);
            wave(1);
        }
        assert_eq!(slots()?, cap + 1);
    }
    assert_eq!(slots()?, turns);
    fs::remove_dir_all(home)?;
    check_own_limit(&plan, path)?;
    check_solo(&plan, path)?;
    check_reach(&plan, &snapshot)?;
    check_cancelled(&plan, path)?;
    check_drain(&plan, path)?;
    check_reports();
    Ok(())
}

struct StopTurn;

static STOP_TURN_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static STOP_TURN_CALLS: AtomicUsize = AtomicUsize::new(0);

impl Machine for StopTurn {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-stop-turn-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        (10_737_418_240, 10_737_418_240)
    }

    fn call(
        &self,
        args: &[&str],
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] == "check" {
            STOP_TURN_CALLS.fetch_add(1, Ordering::SeqCst);
        }
        Ok(machine_verb(args[0]))
    }
}

struct StopOom;

static STOP_OOM_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static STOP_OOM_CALLS: AtomicUsize = AtomicUsize::new(0);

impl Machine for StopOom {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-stop-oom-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        (10_737_418_240, 10_737_418_240)
    }

    fn call(
        &self,
        args: &[&str],
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return Ok(machine_verb(args[0]));
        }
        STOP_OOM_CALLS.fetch_add(1, Ordering::SeqCst);
        STOP_OOM_FLAG.store(true, Ordering::Release);
        let text = "symbiote:started\n\nsymbiote:memory 1073741824 1073741824 0\n";
        Ok(process::Ran {
            code: process::KILLED,
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

fn check_cancelled(plan: &Plan, path: &Path) -> Result<()> {
    use std::io::Write;
    use symbiote_core::schedule::{CHECK_MARGIN_BYTES, CheckPlace};
    use symbiote_engine::{BudgetStop, Lease};
    use symbiote_providers::sandbox::Local;

    let home = StopTurn.check_home()?;
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home)?;
    STOP_TURN_FLAG.store(false, Ordering::Release);
    STOP_TURN_CALLS.store(0, Ordering::SeqCst);
    let usable = 10_737_418_240 - CHECK_MARGIN_BYTES;
    let mut file0 = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("check-0.lock"))?;
    let held0 = Lease::of(file0.try_clone()?)?.context("missing lock 0")?;
    file0.write_all(
        &CheckPlace {
            ticket: 1,
            bytes: usable,
            is_running: true,
        }
        .save(),
    )?;
    let turns = symbiote_engine::check_turns()?;
    let lock1 = home.join("check-1.lock");
    let outcome = std::thread::scope(|scope| {
        let worker = scope
            .spawn(|| Local(&StopTurn, || STOP_TURN_FLAG.load(Ordering::Acquire)).run(plan, path));
        if turns > 1 {
            idle::until("check slot claimed", || {
                fs::File::open(&lock1)
                    .ok()
                    .and_then(|file| Lease::of(file).ok())
                    .is_some_and(|lease| lease.is_none())
            })?;
        } else {
            std::thread::sleep(Duration::from_millis(200));
        }
        STOP_TURN_FLAG.store(true, Ordering::Release);
        Ok::<_, anyhow::Error>(worker.join().expect("turn worker"))
    })?;
    let error = outcome.expect_err("cancelled turn ran");
    assert_eq!(error.downcast_ref(), Some(&BudgetStop::CANCELLED));
    assert_eq!(STOP_TURN_CALLS.load(Ordering::SeqCst), 0);
    if turns > 1 {
        let free = Lease::of(fs::File::open(&lock1)?)?;
        assert!(free.is_some(), "check-1.lock stayed held after stop");
    }
    drop(held0);
    fs::remove_dir_all(&home)?;
    check_cancelled_oom(plan, path)
}

fn check_cancelled_oom(plan: &Plan, path: &Path) -> Result<()> {
    use symbiote_engine::BudgetStop;
    use symbiote_providers::sandbox::Local;

    let home = StopOom.check_home()?;
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home)?;
    STOP_OOM_FLAG.store(false, Ordering::Release);
    STOP_OOM_CALLS.store(0, Ordering::SeqCst);
    let outcome = Local(&StopOom, || STOP_OOM_FLAG.load(Ordering::Acquire)).run(plan, path);
    let error = outcome.expect_err("cancelled oom retry ran");
    assert_eq!(error.downcast_ref(), Some(&BudgetStop::CANCELLED));
    assert_eq!(STOP_OOM_CALLS.load(Ordering::SeqCst), 1);
    fs::remove_dir_all(&home)?;
    Ok(())
}

struct DrainMachine;

static DRAIN_CALLS: AtomicUsize = AtomicUsize::new(0);
static DRAIN_POLLS: AtomicUsize = AtomicUsize::new(0);
static DRAIN_STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Machine for DrainMachine {
    fn check_home(&self) -> Result<std::path::PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-drain-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        const LIMIT: u64 = 10_240 * 1024 * 1024;
        DRAIN_POLLS.fetch_add(1, Ordering::SeqCst);
        (LIMIT, LIMIT)
    }

    fn call(
        &self,
        args: &[&str],
        _input: Vec<u8>,
        _kept: [usize; 2],
        _secs: u64,
    ) -> Result<process::Ran> {
        if args[0] != "check" {
            return Ok(machine_verb(args[0]));
        }
        DRAIN_CALLS.fetch_add(1, Ordering::SeqCst);
        let text = "symbiote:started\n";
        Ok(process::Ran {
            code: 0,
            size: text.len(),
            head: text.into(),
            tail: vec![],
        })
    }
}

struct StopDrain;

impl Drop for StopDrain {
    fn drop(&mut self) {
        DRAIN_STOP.store(true, Ordering::Release);
    }
}

fn hold_place(
    path: &Path,
    place: symbiote_core::schedule::CheckPlace,
) -> Result<symbiote_engine::Lease> {
    use std::io::Write;
    use symbiote_engine::Lease;

    let mut file = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    let lease = Lease::of(file.try_clone()?)?.context("synthetic lock busy")?;
    file.write_all(&place.save())?;
    assert!(path.is_file());
    Ok(lease)
}

fn wait_drain_barrier(lock2: &Path, usable: u64) -> Result<()> {
    use symbiote_core::schedule::CheckPlace;

    let mut seen_at = None;
    for _ in 0..200 {
        ensure!(
            DRAIN_CALLS.load(Ordering::SeqCst) == 0,
            "whole ran during poll barrier"
        );
        if let Ok(raw) = symbiote_engine::bounded(lock2, 32)
            && raw.len() == 17
        {
            let place = CheckPlace::load(&raw, usable);
            if place.ticket == 3 && !place.is_running {
                let start = *seen_at.get_or_insert_with(|| DRAIN_POLLS.load(Ordering::SeqCst));
                if DRAIN_POLLS.load(Ordering::SeqCst) >= start + 4 {
                    assert_eq!(DRAIN_CALLS.load(Ordering::SeqCst), 0);
                    return Ok(());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    bail!("whole did not hold waiting ticket 3 across poll barrier")
}

fn check_drain(plan: &Plan, path: &Path) -> Result<()> {
    use symbiote_core::schedule::{CHECK_MARGIN_BYTES, CheckPlace, Reach};
    use symbiote_providers::sandbox::Local;

    const MIB: u64 = 1024 * 1024;
    if symbiote_engine::check_turns()? < 4 {
        eprintln!("SKIPPED oom backoff: needs 4 check turns");
        return Ok(());
    }
    let home = DrainMachine.check_home()?;
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home)?;
    let usable = 10_240 * MIB - CHECK_MARGIN_BYTES;
    let mut plain = plan.clone();
    plain.recipe.build.clear();
    DRAIN_CALLS.store(0, Ordering::SeqCst);
    DRAIN_POLLS.store(0, Ordering::SeqCst);
    DRAIN_STOP.store(false, Ordering::Release);
    let p0 = CheckPlace {
        ticket: 1,
        bytes: 256 * MIB,
        is_running: true,
    };
    let p1 = CheckPlace {
        ticket: 2,
        bytes: usable,
        is_running: false,
    };
    let held0 = hold_place(&home.join("check-0.lock"), p0)?;
    let held1 = hold_place(&home.join("check-1.lock"), p1)?;
    let lock2 = home.join("check-2.lock");
    let result = std::thread::scope(|scope| -> Result<()> {
        let _stop = StopDrain;
        let worker = scope.spawn(|| {
            Local(&DrainMachine, || DRAIN_STOP.load(Ordering::Acquire)).run_for(
                &plain,
                path,
                Reach::Whole,
            )
        });
        let probe = wait_drain_barrier(&lock2, usable).and_then(|()| {
            let out = Local(&DrainMachine, || false).run_for(&plain, path, Reach::Probe)?;
            assert!(out.is_empty());
            assert_eq!(DRAIN_CALLS.load(Ordering::SeqCst), 1);
            let raw = symbiote_engine::bounded(&lock2, 32)?;
            let place = CheckPlace::load(&raw, usable);
            assert!(place.ticket == 3 && !place.is_running);
            Ok(())
        });
        drop((held0, held1));
        if probe.is_err() {
            DRAIN_STOP.store(true, Ordering::Release);
            let _ = worker.join();
            return probe;
        }
        let out = worker.join().expect("whole worker")?;
        assert!(out.is_empty());
        assert_eq!(DRAIN_CALLS.load(Ordering::SeqCst), 2);
        Ok(())
    });
    let _ = fs::remove_dir_all(&home);
    result
}
