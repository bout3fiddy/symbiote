use super::*;
use std::cell::{Cell, RefCell};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use symbiote_core::line::Kind;
use symbiote_engine::process::Ran;
use symbiote_engine::{Held, Lease, SOURCE_BYTES_MAX, Sheet};
use symbiote_providers::catalog::ERGO;
use symbiote_providers::known_failures;
use symbiote_providers::machine::{check_name, make_room};
use symbiote_providers::sandbox::{Local, Unavailable};
use told::approve;

const FIX: [&str; 3] = ["range.ts", "Math.max", "Math.min"];
const TEST: &str = "range.test.ts";
const EQUAL: &str = "expect(clampToMaximum(5, 5)).toBe(5)";

const NAME: &str = "a number never passes its limit";
const OTHER: &str = "the limit holds for every larger number";
const IMPORTS: &str = "import { test, expect } from 'bun:test'
import { clampToMaximum } from './range'
";

const BUSY: &str = "check_not_started";
const FAULTS: [[&str; 3]; 5] = [
    ["CHECK_SECS = 3000", "CHECK_SECS = 0.001", "check_timed_out"],
    [
        "KILLED = (-9, 137)",
        "KILLED = (0, 1, -9, 137)",
        "machine_out_of_memory",
    ],
    [
        "SPARE_BYTES = 512",
        "SPARE_BYTES = 512 * 1024 ** 3",
        "machine_out_of_disk",
    ],
    [
        "        code = launch(",
        "        raise OSError(errno.EAGAIN, args[0])\n        code = launch(",
        BUSY,
    ],
    [
        "        code = launch(args,",
        "        code = launch([\"/\"],",
        "check_cannot_start",
    ],
];

struct Keeper {
    case: Sample,
    fixes: Vec<Value>,
    told: String,
    lead_only: bool,
}

impl Model for Keeper {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let stage = q["messages"].to_string();
            let payload = merge_payload(&q)?;
            let answer = if payload["evidence"]["bugs"].is_array()
                || stage.contains("Fix the single proven bug at its root cause")
            {
                let last = q["messages"].as_array().and_then(|all| all.last());
                self.told += &last.context("no question")?["content"].to_string();
                let is_last = self.fixes.len() == 1;
                let mut fix = self.fixes[0].clone();
                self.fixes.drain(..usize::from(!is_last));
                if self.lead_only && payload["evidence"]["bugs"].is_array() {
                    let count = fix["edits"].as_array().context("missing edits")?.len();
                    let pieces = Vec::from_iter(0..count);
                    let name = fix["test"].take();
                    fix["bugs"] = json!([
                        {"bug":0,"pieces":pieces,"test":name},
                        {"bug":1,"unfixed":"The second input needs its own test."}
                    ]);
                    return Ok(response(fix));
                }
                fix
            } else if stage.contains("SKEPTICAL REFUTATION") || stage.contains("RAW PROPOSED") {
                json!({"approve":true,"reason":"supported"})
            } else {
                json!({"finding":{"title":"upper bound","probe":self.case.probe}})
            };
            Ok(response(pair::answer(&payload, answer)))
        })
    }
}

fn named(case: Sample, [path, name, text]: [&str; 3]) -> Value {
    let mut fix = edits(&[[case.path, case.before, case.after], [path, "", text]]);
    fix["test"] = json!(name);
    fix
}

fn keep(case: Sample, tests: &str, fixes: &[Value], told: &str) -> Result<Vec<String>> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    if !tests.is_empty() {
        fs::write(dir.path().join(TEST), tests)?;
        repo.git(&["add", TEST])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "tests"])?;
    }
    switch_on(&repo)?;
    pair::waiting(&repo, case)?;
    let model = Keeper {
        case,
        lead_only: fixes.len() > 1,
        fixes: fixes.to_vec(),
        told: String::new(),
    };
    let sandbox = Disposable::new(case)?;
    let mut team = Team { model, sandbox };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(case.runtime),
            ..options()
        },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing run")?;
    assert_eq!(team.model.fixes.len(), 1, "asked too seldom");
    let last = &team.model.told;
    assert!(last.contains(told), "told {last:.2000}, not {told}");
    let record = repo.inspect(run.ticket.id, false)?;
    let Some(proposal) = run.ticket.proposal else {
        assert_eq!(run.outcome, Outcome::NoRepair);
        return Ok(vec![]);
    };
    assert_eq!(run.outcome, Outcome::Ready);
    if !tests.is_empty() {
        let kept = repo.git(&["show", &format!("{}:{TEST}", proposal.commit)])?;
        assert!(kept.starts_with(tests.trim_end()), "changed what was there");
    }
    Ok(serde_json::from_value(record["changed"].clone())?)
}

pub(super) fn switch_on(repo: &Repo) -> Result<()> {
    let policy = repo.root.join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true}"#)?;
    repo.policy(Some(&policy)).map(drop)
}

fn asked_again(case: Sample, test: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    pair::waiting(&repo, case)?;
    repo.add_row(&resume::found(case, None)?.draft())?;
    let whole = named(case, [TEST, NAME, test]);
    let model = Keeper {
        case,
        lead_only: false,
        fixes: vec![case.fix(), whole],
        told: String::new(),
    };
    let sandbox = Disposable::new(case)?;
    let mut team = Team { model, sandbox };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut is_on = false;
    let run = loop {
        let task = ctl.pick(&mut Held::new(), team.models())?;
        let task = if task.is_none() && is_on {
            let proofs = repo.rows(Some(Kind::Proof), None)?;
            assert_eq!(proofs.len(), 2);
            let waiting = symbiote_engine::line::Progress::Waiting;
            assert!(proofs.iter().all(|proof| proof.state == waiting));
            ctl.pick(&mut Held::new(), team.models())?
        } else {
            task
        };
        let task = task.context("no step")?;
        if let ControlFlow::Break(run) = ctl.work(task, &mut team)? {
            break run;
        }
        if team.model.fixes.len() == 1 && !std::mem::replace(&mut is_on, true) {
            approve(&repo, &json!(repo.rows(Some(Kind::Fix), None)?[0]))?;
            switch_on(&repo)?;
            ctl.options.can_ask = false;
            let task = ctl.pick(&mut Held::new(), team.models())?;
            assert!(task.is_none(), "a check turned into a request");
            ctl.options.can_ask = true;
        }
    };
    assert_eq!(run.outcome, Outcome::Ready);
    assert!(team.model.told.contains("no fix without its test"));
    let changed = &repo.inspect(run.ticket.id, false)?["changed"];
    assert_eq!(*changed, json!([TEST, case.path]), "the waiting fix");
    let fixes = repo.rows(Some(Kind::Fix), None)?;
    let [fix, old] = &fixes[..] else {
        bail!("the next fix took the place of the approved one")
    };
    let tries = &json!(fix)["body"]["attempts"]["retries"]["repairs"];
    assert_eq!(*tries, 0, "the switch cost a try");
    let approval = repo.rows(Some(Kind::Approval), None)?.pop();
    let approval = approval.and_then(|row| row.outcome);
    assert_eq!([approval, old.outcome], [Some(Outcome::Stale); 2]);
    Ok(())
}

fn kept_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let test = |name: &str, body: &str| format!("test('{name}', () => {{\n  {body}\n}})\n");
    let [red, idle] = [20, 10].map(|n| format!("expect(clampToMaximum({n}, 10)).toBe(10)"));
    let other = test(OTHER, &red);
    let thrown = "if (clampToMaximum(20, 10) > 10) throw new Error('too large')";
    let file = |tests: &str| format!("{IMPORTS}\n{tests}");
    let fix = |text: &str| named(case, [TEST, NAME, text]);
    let good = fix(&file(&test(NAME, &red)));
    asked_again(case, &file(&test(NAME, &red)))?;
    out_of_reach(case, &good)?;
    endless_log(case)?;
    broken_machine(case, &good)?;
    let mut slow = good.clone();
    slow["edits"][0]["after"] = json!("(n === 12 ? (Bun.sleepSync(4000), Math.min) : Math.min)");
    endless_test(case, &[slow, good.clone()], 2, "upper bound")?;
    let stuck = fix(&file(&test(NAME, &format!("Bun.sleepSync(4000); {red}"))));
    endless_test(case, &[stuck, good.clone()], 2, NAME)?;
    let delay = "if (clampToMaximum(20, 10) > 10) Bun.sleepSync(4000)";
    let stuck = fix(&file(&test(NAME, &format!("{delay}; {red}"))));
    recheck(case, &stuck)?;
    endless_test(case, &[stuck, good.clone()], 3, NAME)?;
    let bare = case.fix();
    let unasked = "no fix without its test";
    assert!(
        keep(case, "", std::slice::from_ref(&bare), unasked)?.is_empty(),
        "kept a fix without a test"
    );
    let green = "has to fail on an assertion without the fix";
    let attempts = [
        (bare, unasked),
        (fix(&file(&test(NAME, &idle))), green),
        (fix(&file(&(test(NAME, &idle) + &other))), green),
        (fix(&file(&test(NAME, thrown))), green),
        (fix(&file(&test(&format!("{NAME} at all"), &red))), green),
    ];
    crate::abreast::independent(&attempts, |(first, told)| {
        assert_eq!(
            keep(case, "", &[first.clone(), good.clone()], told)?,
            [TEST, case.path]
        );
        Ok(())
    })?;
    let same = [fix(&test(NAME, &red)), named(case, [TEST, OTHER, &other])];
    let there = file(&test(NAME, &idle));
    assert_eq!(
        keep(case, &there, &same, "once in its file")?,
        [TEST, case.path]
    );
    Ok(())
}

pub(super) struct Shelf;

const TAKEN: i32 = 75;
const NEWEST: &str = "talk-newest";

static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
static MEMORY: AtomicUsize = AtomicUsize::new(usize::MAX);
static CHECKS: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
static WANTED: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static DISK: tempfile::TempDir = tempdir().expect("shelf directory");
    static INHERITED: RefCell<Option<fs::File>> = const { RefCell::new(None) };
    static NAMES: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    static RESTING: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    static FREE_GB: Cell<u64> = const { Cell::new(99) };
    static CALLS: Cell<u32> = const { Cell::new(0) };
    static DROPS: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    static REUSE: Cell<Option<std::path::PathBuf>> = const { Cell::new(None) };
    static FAILS: Cell<(&str, i32)> = const { Cell::new(("", 0)) };
}

fn record_call(args: &[&str]) -> Result<()> {
    CALLS.set(CALLS.get() + 1);
    if let ["drop", name] = args
        && name.starts_with("base-")
    {
        DROPS.with_borrow_mut(|drops| drops.push((*name).into()));
        if let Some(path) = REUSE.take() {
            let file = fs::File::open(path)?;
            let _held = Lease::shared(file.try_clone()?)?;
            file.set_modified(std::time::SystemTime::now())?;
        }
    }
    Ok(())
}

impl Machine for Shelf {
    fn check_room(&self) -> (u64, u64) {
        let free = MEMORY.load(Ordering::SeqCst) as u64;
        (free, LIMIT.load(Ordering::SeqCst) as u64)
    }

    fn cleaning_lock(&self) -> Result<fs::File> {
        DISK.with(|disk| Ok(fs::File::create(disk.path().join("cleaning.lock"))?))
    }

    fn resting(&self) -> Vec<String> {
        RESTING.with_borrow(Clone::clone)
    }

    fn talk_lock(&self, name: &str) -> Result<fs::File> {
        assert!(name.starts_with("talk-"));
        assert!(!name.contains('/'));
        let lock = DISK.with(|disk| fs::File::create(disk.path().join(name)))?;
        if name == NEWEST && INHERITED.with_borrow(Option::is_none) {
            INHERITED.set(Some(lock.try_clone()?));
        }
        Ok(lock)
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        record_call(args)?;
        if let ["run", name, "off", ..] = args
            && name.starts_with("talk-")
        {
            assert_eq!(FREE_GB.get(), 3, "cleaned before dropping the base");
            let output = FOLDERS.project(name).join("build/output");
            let built = output.exists();
            let ran = FOLDERS.call(args, input, kept, secs)?;
            if built && !output.exists() {
                FREE_GB.set(13);
            }
            return Ok(ran);
        }
        if let ["publish", name, base] = args
            && name.starts_with("talk-")
        {
            NAMES.with_borrow_mut(|names| {
                assert!(base.starts_with("base-temp-"));
                assert!(!names.iter().any(|one| one == base));
                assert_eq!(names.extract_if(.., |one| one == name).count(), 1);
                names.insert(0, (*base).into());
            });
            FREE_GB.set(10);
            return FOLDERS.call(&["drop", name], input, kept, secs);
        }
        let mut said = String::new();
        let (verb, code) = FAILS.get();
        let code = [0, code][usize::from(args[0] == verb)];
        NAMES.with_borrow_mut(|names| match args {
            ["list"] => said = names.iter().map(|name| format!("{name}\n")).collect(),
            ["free"] => {
                assert!(!names.iter().any(|name| name.starts_with("base-temp-")));
                said = format!("{}000000000\n", FREE_GB.get());
            }
            ["run", ..] => said += "symbiote:started\n",
            ["check", ..] => {
                let running = CHECKS.fetch_add(1, Ordering::SeqCst) + 1;
                MOST.fetch_max(running, Ordering::SeqCst);
                let is_met = |_| {
                    std::thread::sleep(Duration::from_millis(200));
                    MOST.load(Ordering::SeqCst) >= WANTED.load(Ordering::SeqCst)
                };
                assert!((0..300).any(is_met), "a place stays empty");
                assert!(CHECKS.fetch_sub(1, Ordering::SeqCst) > 0);
                said += "symbiote:started\n";
            }
            ["publish", draft, base] => {
                names.retain(|name| name != draft);
                names.insert(0, (*base).into());
            }
            ["new", _] => assert!(FREE_GB.get() > 8, "prepares on a full disk"),
            ["drop", _] if code != 0 => {}
            ["drop", name] => {
                let freed = names.extract_if(.., |one| one == name).count() as u64;
                FREE_GB.set(FREE_GB.get() + 3 * freed);
            }
            ["from", _, name] => {
                assert!(!names.iter().any(|one| one == name), "made {name} twice");
                names.insert(0, (*name).into());
            }
            _ => panic!("{args:?}"),
        });
        Ok(Ran {
            code,
            size: said.len(),
            head: said.into(),
            tail: vec![],
        })
    }
}

fn two_projects(plan: &Plan, path: &Path, turns: usize) -> Result<()> {
    let other = tempdir()?;
    let mut second = plan.clone();
    second.project = other.path().to_string_lossy().into_owned();
    assert!(turns > 0);
    WANTED.store(turns, Ordering::SeqCst);
    MOST.store(0, Ordering::SeqCst);
    let check = |plan| Local(&Shelf, || false).run(plan, path).map(drop);
    std::thread::scope(|scope| {
        let tasks = [plan, &second].into_iter().cycle().take(2 * turns);
        let tasks = Vec::from_iter(tasks.map(|p| scope.spawn(move || check(p))));
        for task in tasks {
            task.join().expect("check")?;
        }
        anyhow::Ok(())
    })?;
    assert_eq!(
        MOST.load(Ordering::SeqCst),
        turns,
        "two projects doubled capacity"
    );
    assert_eq!(CHECKS.load(Ordering::SeqCst), 0);
    Ok(())
}

fn shelf(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let prepared = |setup: &str, names: &[String], free_gb: u64| -> Result<Vec<String>> {
        let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
        plan.recipe.setup = vec![vec![setup.into()]];
        NAMES.set(names.to_vec());
        FREE_GB.set(free_gb);
        Local(&Shelf, || false).prepare(&plan, &snapshot)?;
        Ok(NAMES.take())
    };
    let old = old_bases("j", 9)?;
    let mut names = prepared("one", &old, 99)?;
    assert_eq!(names[1..], old, "took a base with enough room");
    assert_eq!(prepared("one", &names, 10)?, names);
    assert_eq!(prepared("one", &old[..3], 1)?, names[..1]);
    names.rotate_left(1);
    let cleaning = Shelf.cleaning_lock()?;
    cleaning.lock()?;
    assert!(Shelf.cleaning_lock()?.try_lock().is_err());
    let other = || -> Result<()> {
        Shelf
            .cleaning_lock()?
            .try_lock()
            .context("another disk blocks eviction")?;
        let left = prepared("two", &names, 1)?;
        assert_eq!(left[1..], [&names[..5], &names[9..]].concat());
        let again = prepared("two", &left, 1)?;
        assert_eq!(again, [&left[..2], &left[6..]].concat());
        Ok(())
    };
    let path = snapshot.path();
    fs::write(path.join(RUNNER), "")?;
    let (mut compiled, mut patient) = (plan.clone(), plan.clone());
    compiled.recipe.build = vec![vec!["build".into()]];
    patient.recipe = plan.recipe.patient();
    let turns = symbiote_engine::check_turns()?;
    let light = turns.min(4);
    for (plan, most) in [(&plan, light), (&compiled, 1), (&patient, light)] {
        WANTED.store(most, Ordering::SeqCst);
        MOST.store(0, Ordering::SeqCst);
        let check = || Local(&Shelf, || false).run(plan, path).map(drop);
        std::thread::scope(|all| {
            let checks = [(); 4].map(|_| all.spawn(check));
            let others = checks.into_iter().chain([all.spawn(other)]);
            let mut ended = others.map(|one| one.join());
            ended.try_for_each(|one| one.expect("a worker beside others"))
        })?;
        assert_eq!(MOST.load(Ordering::SeqCst), most, "checks at once");
    }
    two_projects(&plan, snapshot.path(), turns)?;
    for (limit, slots) in [(5995, 1), (8704, 2)] {
        LIMIT.store(limit * 1024 * 1024, Ordering::SeqCst);
        let width = turns.min(slots);
        assert_eq!(
            symbiote_providers::machine::check_slots(&Shelf, &plan.project)?.any,
            width
        );
        two_projects(&plan, snapshot.path(), width)?;
    }
    LIMIT.store(usize::MAX, Ordering::SeqCst);
    for (free, slots) in [(4095, 1), (4096, turns), (0, 1)] {
        MEMORY.store(free * 1024 * 1024, Ordering::SeqCst);
        two_projects(&plan, snapshot.path(), slots)?;
    }
    drop(cleaning);
    check_failures(&plan, snapshot.path(), turns)
}

fn check_failures(plan: &Plan, path: &Path, turns: usize) -> Result<()> {
    MEMORY.store(usize::MAX, Ordering::SeqCst);
    WANTED.store(1, Ordering::SeqCst);
    let check = || Local(&Shelf, || false).run(plan, path).map(drop);
    if turns > 1 {
        let other = fs::File::open(symbiote_engine::storage_home()?.join("check-0.lock"))?;
        other.lock()?;
        check().context("one check waits for another")?;
    }
    FAILS.set(("drop", TAKEN));
    assert!(check().is_err(), "left a copy behind in silence");
    let all: Vec<_> = (0..turns).map(|p| check_name(&plan.project, p)).collect();
    let left = NAMES.replace(all.clone());
    assert_eq!(left.len(), 1);
    assert!(all.contains(&left[0]));
    assert!(check().is_err(), "ignored a failed drop before reuse");
    assert_eq!(NAMES.take(), all, "copies pile up");
    FAILS.set(("check", process::TIMED_OUT));
    let late = check().err().context("a check without an end")?;
    let why = late.downcast_ref::<Unavailable>().context("a verdict")?;
    assert_eq!(why.0, "check_timed_out");
    assert_eq!(NAMES.take(), [""; 0]);
    Ok(())
}

pub(super) fn full_disk() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    pair::waiting(&repo, case)?;
    repo.add_row(&resume::found(case, None)?.draft())?;
    let mut team = Team {
        model: resume::AnyStage(case, "supported"),
        sandbox: Local(&Shelf, || false),
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    FREE_GB.set(0);
    NAMES.set(vec!["temp-in-use".into()]);
    for _ in 0..4 {
        let run = ctl.round(&mut team)?.context("no retry")?;
        assert_eq!((run.ticket.id, run.outcome), (2, Outcome::Interrupted));
        let [waiting, left] = &repo.unfinished()?[..] else {
            bail!("gave up on a full disk")
        };
        assert_eq!(waiting.after_ms, u64::MAX);
        assert_eq!((left.id, left.cut_offs), (2, 0));
        assert!(left.after_ms > 0);
        assert_eq!(
            repo.rows(Some(Kind::Bug), None)?[0].tries,
            1,
            "another bug try"
        );
        wake(&repo)?;
    }
    caches()?;
    few_bases(case)?;
    let (run, actions) = resume::next_round(&repo, case, "supported")?;
    assert_eq!((run.ticket.id, run.outcome), (2, Outcome::Ready));
    assert_eq!(actions.first(), Some(&Action::Prove));
    desk::kept_on_disk()
}

fn few_bases(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let locks = symbiote_engine::storage_home()?.join("bases");
    let old = old_bases("k", 40)?;
    let warm = format!("{}-warm", old[39]);
    NAMES.set(old.iter().rev().cloned().collect());
    let saved = ["base-none", "talk-open", "temp-in-use"].map(String::from);
    NAMES.with_borrow_mut(|names| {
        names.push(warm.clone());
        names.extend(saved.clone());
    });
    FREE_GB.set(99);
    let mut prepared = |setup: u32| -> Result<Vec<String>> {
        plan.recipe.setup = vec![vec![setup.to_string()]];
        Local(&Shelf, || false).prepare(&plan, &snapshot)?;
        Ok(NAMES.with_borrow(Clone::clone))
    };
    DROPS.take();
    let held = Lease::shared(fs::File::open(locks.join(&old[39]))?)?;
    REUSE.set(Some(locks.join(&old[37])));
    let first = prepared(0)?;
    assert_eq!(DROPS.take(), [old[38].clone(), old[36].clone()]);
    assert!(first.contains(&warm));
    assert!(first.contains(&old[39]));
    assert!(first.contains(&old[37]));
    assert!(first[0].starts_with("base-"));
    assert!(!old.contains(&first[0]));
    assert_eq!(first.len(), old.len() + saved.len());
    assert_eq!(prepared(0)?, first, "trimmed without a new base");
    assert!(DROPS.take().is_empty());
    drop(held);
    let second = prepared(1)?;
    assert_eq!(DROPS.take(), [warm, old[39].clone()]);
    assert!(second.contains(&first[0]));
    let turn = Shelf.cleaning_lock()?;
    turn.lock()?;
    assert_eq!(prepared(2)?[1..], second);
    drop(turn);
    FAILS.set(("publish", TAKEN));
    prepared(3)?;
    assert!(DROPS.take().is_empty(), "trimmed after losing publication");
    FAILS.set(("drop", TAKEN));
    let before = NAMES.with_borrow(Clone::clone);
    assert_eq!(prepared(4)?[1..], before);
    assert_eq!(DROPS.take(), [old[35].clone(), old[34].clone()]);
    FAILS.set(("", 0));
    for nr in 5..18 {
        prepared(nr)?;
    }
    let few = prepared(18)?;
    assert_eq!(few.len(), 32 + 2, "bases pile up with enough room");
    assert!(few.ends_with(&saved));
    for name in old.iter().filter(|name| few.contains(name)) {
        last_use(&locks.join(name), 59)?;
    }
    assert_eq!(prepared(19)?[1..], few, "dropped a recent base");
    base_pressure(&mut plan, &snapshot, &locks, &old)
}

fn old_bases(group: &str, count: u32) -> Result<Vec<String>> {
    assert_eq!(group.len(), 1);
    assert!(count <= 40);
    let locks = symbiote_engine::storage_home()?.join("bases");
    fs::create_dir_all(&locks)?;
    let old: Vec<_> = (0..count)
        .map(|nr| format!("base-{group}{nr:03}"))
        .collect();
    for (name, minutes) in old.iter().zip(61..) {
        last_use(&locks.join(name), minutes)?;
    }
    Ok(old)
}

fn last_use(path: &Path, minutes: u64) -> Result<()> {
    assert!(path.is_absolute());
    let ago = Duration::from_secs(minutes * 60);
    let at = std::time::SystemTime::now() - ago;
    Ok(fs::File::create(path)?.set_modified(at)?)
}

fn base_pressure(plan: &mut Plan, snapshot: &Snapshot, locks: &Path, old: &[String]) -> Result<()> {
    NAMES.set(old[..31].to_vec());
    for (name, minutes) in old[..31].iter().zip((61..92).rev()) {
        last_use(&locks.join(name), minutes)?;
    }
    DROPS.take();
    CALLS.set(0);
    Local(&Shelf, || false).prepare(plan, snapshot)?;
    assert_eq!(CALLS.get(), 7, "extra work at the cap");
    assert!(DROPS.take().is_empty());
    let cold = NAMES.with_borrow(|names| names[0].clone());
    plan.recipe.build = vec![vec!["build".into()]];
    Local(&Shelf, || false).prepare(plan, snapshot)?;
    assert_eq!(DROPS.take(), old[..1]);
    let pair = NAMES.take();
    assert_eq!(pair.len(), 32);
    assert_eq!(pair[..2], [format!("{cold}-warm"), cold]);
    NAMES.set(old[..3].to_vec());
    FREE_GB.set(7);
    assert!(make_room(&Shelf, None)?);
    assert_eq!(DROPS.take(), old[..2]);
    assert_eq!(NAMES.take(), old[2..3]);
    FREE_GB.set(0);
    Ok(())
}

fn caches() -> Result<()> {
    let tag = "Signature: 8a477f597d28d172789f06886806bc55\n# Cache directory";
    let [new, old] = ["talk-newer", "talk-older"];
    for name in [new, old] {
        let root = FOLDERS.project(name);
        fs::create_dir_all(root.join("build"))?;
        copies::own(&root, &["git", "init", "-q"])?;
        fs::write(root.join(".gitignore"), "build/\nnode_modules/\n")?;
        fs::create_dir(root.join("node_modules"))?;
        fs::write(root.join("node_modules/dependency"), "installed")?;
        fs::write(root.join("build/CACHEDIR.TAG"), tag)?;
        fs::write(root.join(".git/CACHEDIR.TAG"), tag)?;
        fs::create_dir(root.join("notes.d"))?;
        fs::write(root.join("notes.d/CACHEDIR.TAG"), format!("invalid {tag}"))?;
        fs::create_dir(root.join("linked"))?;
        std::os::unix::fs::symlink("../.git/CACHEDIR.TAG", root.join("linked/CACHEDIR.TAG"))?;
        std::os::unix::fs::symlink(".git", root.join("link"))?;
        fs::write(root.join("build/output"), "compiled")?;
        fs::write(root.join("notes"), "unsaved")?;
        fs::write(root.join("source"), "before")?;
        copies::own(&root, &["git", "add", "source"])?;
        fs::write(root.join("source"), "after")?;
    }
    NAMES.set(vec![
        new.into(),
        "base-worn".into(),
        old.into(),
        "temp-in-use".into(),
    ]);
    assert!(make_room(&Shelf, None)?);
    assert_eq!(NAMES.take(), [new, old, "temp-in-use"]);
    for name in [new, old] {
        let root = FOLDERS.project(name);
        assert_eq!(root.join("build").exists(), name == new);
        assert_eq!(
            fixture_text(root.join("node_modules/dependency"))?,
            "installed"
        );
        assert_eq!(fixture_text(root.join(".git/CACHEDIR.TAG"))?, tag);
        assert!(root.join("notes.d/CACHEDIR.TAG").is_file());
        assert!(root.join("linked/CACHEDIR.TAG").is_symlink());
        assert!(root.join("link").is_symlink());
        assert_eq!(fixture_text(root.join("notes"))?, "unsaved");
        assert_eq!(fixture_text(root.join("source"))?, "after");
        FOLDERS.call(&["drop", name], vec![], [0, 0], 60)?;
    }
    Ok(())
}

pub(super) fn evict(repo: &Repo, name: &str) -> Result<()> {
    assert!(FOLDERS.project(name).exists());
    fs::create_dir_all(FOLDERS.project(NEWEST))?;
    FREE_GB.set(3);
    NAMES.set(vec![NEWEST.into(), name.into(), "temp-in-use".into()]);
    let held = Lease::shared(Shelf.talk_lock(name)?)?;
    assert!(
        !make_room(&Shelf, Some(&repo.project()))?,
        "evicted a leased copy"
    );
    assert!(FOLDERS.project(name).exists());
    NAMES.with_borrow(|names| assert_eq!(names, &[NEWEST, name, "temp-in-use"]));
    let done = "INSERT INTO run (id, record, written)
        SELECT ?1, json_set(record, '$.outcome', 'interrupted'), -?1 FROM run WHERE id = 1";
    let [closed, saved] = [2, 3].map(|id| name.replacen("-1-", &format!("-{id}-"), 1));
    for (id, copy) in [(3, &saved), (2, &closed)] {
        assert_eq!(repo.write(done, [id])?, 1);
        fs::create_dir_all(FOLDERS.project(copy))?;
        NAMES.with_borrow_mut(|names| names.insert(0, copy.clone()));
    }
    let keep = "INSERT INTO talk SELECT 3, who, step,
        json_set(record, '$.copy', ?1, '$.answer', json('{}')) FROM talk WHERE run = 1";
    assert_eq!(repo.write(keep, [&saved])?, 1);
    assert!(make_room(&Shelf, Some(&repo.project()))?);
    assert!(!FOLDERS.project(&closed).exists(), "left the finished copy");
    assert_eq!(FREE_GB.get(), 13);
    assert!(FOLDERS.project(name).exists());
    assert!(FOLDERS.project(&saved).exists());
    drop(held);
    let younger = name.replacen("-1-", "-4-", 1);
    let another = "INSERT INTO run (id, record, written)
        SELECT 4, json_set(record, '$.run.id', 4), written + 1 FROM run WHERE id = 1";
    assert_eq!(repo.write(another, [])?, 1);
    let next = "INSERT INTO next SELECT 4, cut_offs, after_ms, record FROM next WHERE run = 1";
    assert_eq!(repo.write(next, [])?, 1);
    let talk = "INSERT INTO talk SELECT 4, who, step,
        json_set(record, '$.copy', ?1) FROM talk WHERE run = 1";
    assert_eq!(repo.write(talk, [&younger])?, 1);
    FOLDERS.call(&["from", name, &younger], vec![], [0, 0], 60)?;
    NAMES.with_borrow_mut(|names| names.push(younger.clone()));
    FREE_GB.set(3);
    RESTING.set(vec![repo.project()]);
    let reclaimed = make_room(&Shelf, None);
    RESTING.take();
    assert!(reclaimed?, "a sleeping run blocks the disk");
    assert_eq!(FREE_GB.get(), 13);
    assert!(!FOLDERS.project(name).exists());
    assert!(FOLDERS.project(&younger).exists());
    assert_eq!(repo.write("DELETE FROM next WHERE run = 4", [])?, 1);
    assert_eq!(repo.write("DELETE FROM talk WHERE run = 4", [])?, 1);
    assert_eq!(repo.write("DELETE FROM run WHERE id = 4", [])?, 1);
    FOLDERS.call(&["drop", &younger], vec![], [0, 0], 60)?;
    assert_eq!(repo.unfinished()?.len(), 1);
    assert!(INHERITED.take().is_some());
    assert_eq!(
        NAMES.take(),
        [saved.as_str(), NEWEST, "temp-in-use", &younger]
    );
    assert!(FOLDERS.project(NEWEST).exists());
    assert!(FOLDERS.project(&saved).exists(), "lost a saved answer");
    assert_eq!(repo.write("DELETE FROM talk WHERE run = 3", [])?, 1);
    assert_eq!(repo.write("DELETE FROM run WHERE id IN (2, 3)", [])?, 2);
    FOLDERS.call(&["drop", &saved], vec![], [0, 0], 60)?;
    FOLDERS.call(&["drop", NEWEST], vec![], [0, 0], 60)?;
    Ok(())
}

pub(super) fn in_use(name: &str) -> Result<()> {
    assert!(name.starts_with("talk-"));
    FREE_GB.set(0);
    NAMES.set(vec![name.into()]);
    assert!(!make_room(&Shelf, None)?, "cleaned a copy between commands");
    assert_eq!(NAMES.take(), [name]);
    Ok(())
}

pub(super) fn impatient(slow: bool) -> impl Sandbox {
    Broken {
        own: Local(&FOLDERS, || false),
        trips: 0,
        fault: slow.then_some((1, ["PROBE_SECS = 300", "PROBE_SECS = 1", "endless"])),
        lost: vec![],
    }
}

struct Broken {
    own: Local,
    trips: usize,
    fault: Option<(usize, [&'static str; 3])>,
    lost: Vec<&'static str>,
}

impl Broken {
    fn due(&self) -> Option<(usize, [&'static str; 3])> {
        let (at, fault) = self.fault?;
        (at..at + times(fault))
            .contains(&self.trips)
            .then_some((at, fault))
    }
}

fn times(fault: [&str; 3]) -> usize {
    [1, 4][usize::from(fault[2] == BUSY)]
}

impl Sandbox for Broken {
    fn machine(&self) -> &dyn Machine {
        self.own.machine()
    }

    fn prepare(&mut self, plan: &Plan, snapshot: &Snapshot) -> Result<()> {
        self.own.prepare(plan, snapshot)
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        self.trips += 1;
        if let Some((_, [before, after, _])) = self.due() {
            let runner = fixture_text(root.join(RUNNER))?;
            let before = if before == "CHECK_SECS = 3000" {
                let limit = runner
                    .lines()
                    .find(|line| line.starts_with("CHECK_SECS = "))
                    .context("no limit")?;
                assert!(
                    matches!(
                        limit,
                        "CHECK_SECS = 3000" | "CHECK_SECS = 3900" | "CHECK_SECS = 4800"
                    ),
                    "{limit}"
                );
                limit
            } else {
                before
            };
            assert_eq!(runner.matches(before).count(), 1, "{before}");
            fs::write(root.join(RUNNER), runner.replace(before, after))?;
        }
        self.own.run(plan, root).inspect_err(|error| {
            let why = error.downcast_ref::<Unavailable>();
            self.lost.push(why.map_or("a verdict", |why| why.0));
        })
    }
}

fn broken_machine(case: Sample, fix: &Value) -> Result<()> {
    let fixes = std::slice::from_ref(fix);
    let (trips, whole, ..) = checked_on(case, fixes, None)?;
    assert_eq!(trips, 3, "proof, patch and test without the patch");
    let full = [
        "        code = launch(",
        r#"        if probe:
            shutil.disk_usage = lambda _: type("Disk", (), {"free": 0})
            raise subprocess.TimeoutExpired(args, seconds)
        code = launch("#,
        "machine_out_of_disk",
    ];
    let (_, stages, lost, _) = checked_on(case, fixes, Some((2, full)))?;
    assert_eq!(lost, ["machine_out_of_disk"]);
    assert_eq!(stages, whole);
    let cases: Vec<_> = (1..=trips)
        .flat_map(|at| FAULTS.map(|fault| (at, fault)))
        .collect();
    let seen = crate::abreast::independent(&cases, |&(at, fault)| {
        let (_, stages, lost, _) = checked_on(case, fixes, Some((at, fault)))?;
        assert_eq!(stages, whole, "a verdict of the machine: {at} {fault:?}");
        let is_unseen = fault[2] == "machine_out_of_disk" && lost.is_empty();
        let due = vec![fault[2]; times(fault)];
        assert!(is_unseen || lost == due, "{at} {fault:?}: {lost:?}");
        Ok(usize::from(!is_unseen))
    })?
    .into_iter()
    .sum::<usize>();
    let others = trips * (FAULTS.len() - 1);
    assert!(
        (others + 1..others + trips).contains(&seen),
        "{seen} faults"
    );
    Ok(())
}

fn endless_log(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let call = "        code = launch(";
    let elapsed = r#"        if args == ["true"]:
            if not TIMINGS:
                assert 2900 < seconds <= 3000, seconds
                now = time.monotonic()
                time.monotonic = lambda: now + 1200
            else:
                assert 1700 < seconds <= 1800, seconds
        code = launch("#;
    let mut sandbox = Broken {
        own: Local(&FOLDERS, || false),
        trips: 0,
        fault: Some((1, [call, elapsed, ""])),
        lost: vec![],
    };
    plan.recipe.checks = vec![vec!["true".into()]; 2];
    sandbox.prepare(&plan, &snapshot)?;
    let passed = known_failures(&mut sandbox, &plan, &snapshot, &mut Sheet::default())?;
    assert_eq!(passed, Some(vec![]));
    let long = "head -c 8000000 /dev/zero && echo whole";
    plan.recipe.checks = vec![["sh", "-c", long].map(str::to_owned).into()];
    let limit = "FILE_BYTES_MAX = 4 * 1024 * 1024 * 1024\n";
    for (most, is_whole) in [
        ("FILE_BYTES_MAX = 16 * 1024 * 1024\n", true),
        ("FILE_BYTES_MAX = 4 * 1024 * 1024\n", false),
    ] {
        let mut sandbox = Broken {
            own: Local(&FOLDERS, || false),
            trips: 0,
            fault: Some((1, [limit, most, ""])),
            lost: vec![],
        };
        sandbox.prepare(&plan, &snapshot)?;
        let seen = known_failures(&mut sandbox, &plan, &snapshot, &mut Sheet::default())?;
        assert_eq!(seen.is_some(), is_whole, "{most}: {seen:?}");
    }
    Ok(())
}

fn recheck(case: Sample, stuck: &Value) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    switch_on(&repo)?;
    let plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let step = Step::Verify(symbiote_core::Candidate {
        proof: symbiote_core::Proof {
            claim: resume::found(case, None)?.claim.context("no claim")?,
            failure: "earlier failure".into(),
            judge_reasons: vec![],
            ways: vec![],
            update: None,
            rest: vec![],
        },
        edit: whole(snapshot.path(), stuck.clone())?,
    });
    let mut sandbox = Broken {
        own: Local(&FOLDERS, || false),
        trips: 0,
        fault: Some((2, ["PROBE_SECS = 300", "PROBE_SECS = 1", "endless"])),
        lost: vec![],
    };
    let mut sheet = Sheet {
        proves_again: true,
        ..Sheet::default()
    };
    sandbox.prepare(&plan, &snapshot)?;
    let seen =
        symbiote_providers::check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
    assert_eq!(sandbox.trips, 2, "checked an old proof after a timeout");
    assert!(seen.repair_failed() && sheet.proves_again && !sheet.is_gone);
    let told = sheet.correction.context("no correction")?;
    let why = told["check_diagnostic"].as_str().context("no diagnosis")?;
    assert!(why.contains(NAME) && why.contains("did not end"), "{why}");
    Ok(())
}

fn endless_test(case: Sample, fixes: &[Value], at: usize, why: &str) -> Result<()> {
    let short = ["PROBE_SECS = 300", "PROBE_SECS = 1", "endless"];
    let (trips, stages, lost, told) = checked_on(case, fixes, Some((at, short)))?;
    assert_eq!(lost, [""; 0], "the machine took the blame");
    let failed = json!(["verify", "checks_failed"]);
    assert_eq!(stages.iter().filter(|stage| **stage == failed).count(), 2);
    assert!(told.contains("did not end") && told.contains(why), "{told}");
    assert_eq!(trips, at + 2, "repeated a stopped test");
    Ok(())
}

type Checked = (usize, Vec<Value>, Vec<&'static str>, String);

fn checked_on(
    case: Sample,
    fixes: &[Value],
    fault: Option<(usize, [&'static str; 3])>,
) -> Result<Checked> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    switch_on(&repo)?;
    pair::waiting(&repo, case)?;
    let model = Keeper {
        case,
        lead_only: fixes.len() > 1,
        fixes: fixes.to_vec(),
        told: String::new(),
    };
    let sandbox = Broken {
        own: Local(&FOLDERS, || false),
        trips: 0,
        fault,
        lost: vec![],
    };
    let mut team = Team { model, sandbox };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut run = ctl.round(&mut team)?.context("missing run")?;
    for _ in 0..fault.map_or(0, |(_, fault)| times(fault)) {
        if run.outcome != Outcome::Interrupted {
            break;
        }
        wake(&repo)?;
        run = ctl.round(&mut team)?.context("missing run")?;
    }
    assert_eq!(run.outcome, Outcome::Ready, "{fault:?}");
    if matches!(fault, Some((2, [_, _, "endless"]))) {
        let suite = "SELECT json_quote(count(*)) FROM stage, json_each(record, '$.meter.checks')
            WHERE record ->> '$.result' = 'checks_failed' AND value ->> '$.phase' = 'check'";
        assert_eq!(
            repo.read::<usize>(suite, [])?,
            [0],
            "ran the suite after a timeout"
        );
    }
    let summary = "SELECT record -> '$.meter.summary' FROM stage
        WHERE record ->> '$.result' = 'checks_failed'";
    let told = repo.read::<String>(summary, [])?.join("\n");
    if matches!(fault, Some((_, [_, _, "endless"]))) {
        assert!(team.model.told.contains("did not end"));
        let failed = "SELECT json_array(count(*), count(DISTINCT run),
            count(DISTINCT record ->> '$.started_ms'), count(DISTINCT record ->> '$.meter.summary'))
            FROM stage WHERE record ->> '$.result' = 'checks_failed'";
        assert_eq!(repo.read::<[usize; 4]>(failed, [])?, [[2, 2, 1, 1]]);
    }
    let pauses = &repo.inspect(run.ticket.id, false)?["prior_attempts"];
    let pauses = pauses.as_array().map_or(0, Vec::len);
    assert!(pauses <= 2, "{pauses} pauses fill the history");
    let ends = "SELECT json_array(record -> '$.action', record -> '$.result') FROM stage
        ORDER BY run, nr";
    let stages = repo.read(ends, [])?;
    let sandbox = team.sandbox;
    Ok((sandbox.trips, stages, sandbox.lost, told))
}

fn out_of_reach(case: Sample, good: &Value) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    switch_on(&repo)?;
    let file = dir.path().join(TEST);
    let place = |is_there: bool| -> Result<Plan> {
        if is_there {
            repo.git(&["add", TEST])?;
            repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "tests"])?;
        }
        repo.plan(repo.discover(Some(case.runtime))?, case.runtime)
    };
    let plan = place(false)?;
    assert_eq!(plan.kept_test, Ok(TEST.into()));
    let snapshot = repo.snapshot(&plan)?;
    let mut fix = good.clone();
    fix["parts"] = json!([{"pieces":[0,1],"test":NAME},{"pieces":[0,1],"test":OTHER}]);
    let mut edit = whole(snapshot.path(), fix)?;
    assert!(edit.is_split(2));
    let why = snapshot
        .kept_tests(&plan, &edit)
        .expect_err("missing companion test");
    assert!(why.contains("no fix without its test"), "{why}");
    edit.parts[1].test = Some(NAME.into());
    assert!(snapshot.kept_tests(&plan, &edit).is_err());
    std::os::unix::fs::symlink("gone.ts", &file)?;
    let none = Err("no test file here may be changed");
    let plan = place(true)?;
    assert_eq!(plan.kept_test, none, "a test instead of a link");
    for test in ["", NAME] {
        let mut fix = case.fix();
        fix["test"] = json!(test);
        let snapshot = repo.snapshot(&plan)?;
        let fit = snapshot.fitting(&plan, whole(snapshot.path(), fix)?);
        let fit = fit.map_err(anyhow::Error::msg)?;
        assert_eq!(fit.test, None, "a test that nobody ran: {test:?}");
    }
    let near = format!("{TEST}x");
    for path in ["a.test.ts", &near, "z.test.ts"] {
        fs::write(dir.path().join(path), IMPORTS)?;
        repo.git(&["add", path])?;
    }
    let elsewhere = Ok(near);
    fs::remove_file(&file)?;
    fs::write(&file, "\n".repeat(SOURCE_BYTES_MAX + 1))?;
    assert_eq!(place(true)?.kept_test, elsewhere, "a test nobody can add");
    fs::write(&file, "\n".repeat(SOURCE_BYTES_MAX - 1) + "x")?;
    let plan = place(true)?;
    assert_eq!(plan.kept_test, Ok(TEST.into()));
    let snapshot = repo.snapshot(&plan)?;
    edit.edits[1].path = "a.test.ts".into();
    edit.edits[1].after = edit.edits[1].after.replace(IMPORTS, "");
    edit.edits.push(edit.edits[1].clone());
    edit.edits[2].path = "z.test.ts".into();
    for (nr, first) in ["z.test.ts", "a.test.ts"].into_iter().enumerate() {
        edit.parts[nr].pieces.push(2);
        let tests = snapshot
            .kept_tests(&plan, &edit)
            .map_err(anyhow::Error::msg)?;
        assert_eq!(tests.len(), 2);
        assert_eq!(tests[0].existing.as_deref(), Some(first));
        assert_ne!(tests[0].existing, tests[1].existing);
    }
    for (added, told) in [("let two = 2", "oversized"), ("\0", "NUL")] {
        let edit = whole(snapshot.path(), named(case, [TEST, NAME, added]))?;
        let why = snapshot.try_patched(&plan, &edit).err();
        assert!(why.is_some_and(|why| why.contains(told)), "took {added:?}");
    }
    Ok(())
}

pub(super) fn kept_elsewhere(runtime: Runtime) -> Result<()> {
    let case = sample(runtime);
    let [path, name] = match runtime {
        Runtime::Node => ["range.test.mts", "symbiote_probe"],
        Runtime::Rust => ["tests/lib.rs", "symbiote_probe"],
        Runtime::Go => ["clamp_test.go", "TestNeverAboveLimit"],
        Runtime::Zig => ["src/root_test.zig", "symbiote_probe"],
        Runtime::Python => {
            assert_eq!(keep(case, "", &[case.fix()], "")?.len(), 1);
            return Ok(());
        }
        Runtime::Bun | Runtime::Custom => return Ok(()),
    };
    let test = case.probe.replace("TestSymbiote", name);
    let files = keep(case, "", &[named(case, [path, name, &test])], "")?;
    assert_eq!(files.len(), 2, "{files:?}");
    Ok(())
}

pub(super) fn hardening_replay() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    install_checks(&repo)?;
    reject_weakened(&repo)?;
    shelf(case)?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: HardenModel {
            turn: 0,
            probe: case.probe.into(),
        },
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing hardening run")?;
    assert!(run.outcome == Outcome::Ready);
    assert!(
        team.model.turn == 7,
        "hardening replay failed: {:?} turns={}",
        run.outcome,
        team.model.turn
    );
    let review = repo.review(run.ticket.id)?;
    let files = review["files"].as_array().context("missing files")?;
    assert!(files.len() == 3);
    assert!(files.iter().any(|f| f == "range.ts"));
    assert!(files.iter().any(|f| f == "range.test.ts"));
    assert!(
        files.iter().any(|f| f == "spec/invariant.txt"),
        "hardening files missing from review bundle: {files:?}"
    );
    kept_replay()
}

fn install_checks(repo: &Repo) -> Result<()> {
    fs::write(
        repo.root.join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\ntest('equal', () => \
            {\n  expect(clampToMaximum(5, 5)).toBe(5)\n})\n",
    )?;
    fs::create_dir_all(repo.root.join("spec"))?;
    fs::write(repo.root.join("spec/invariant.txt"), "INVARIANT: base\n")?;
    fs::write(
        repo.root.join("check_spec.py"),
        "from pathlib import Path\n\
            spec = Path('spec/invariant.txt').read_text()\n\
            src = Path('range.ts').read_text()\n\
            if 'INVARIANT: clamp_min' in spec and 'Math.min' not in \
            src:\n    raise SystemExit(1)\n",
    )?;
    repo.git(&[
        "add",
        "range.test.ts",
        "spec/invariant.txt",
        "check_spec.py",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "hardening"])?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(
        &policy,
        serde_json::to_vec(&json!({
            "max_files": 4,
            "exclude": ["check_spec.py"],
            "hardening_paths": ["spec/"],
            "mutation_verify": ["python3", "check_spec.py"]
        }))?,
    )?;
    repo.policy(Some(&policy))?;

    Ok(())
}

fn reject_weakened(repo: &Repo) -> Result<()> {
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun)?;
    let snapshot = repo.snapshot(&plan)?;
    let weaker = "expect(clampToMaximum(5, 5)).toBeDefined()";
    let skipped = format!("expect(clampToMaximum(20, 10)).toBe(10)\n  return\n  {EQUAL}");
    for after in [weaker, &skipped] {
        let edit = whole(snapshot.path(), edits(&[FIX, [TEST, EQUAL, after]]))?;
        assert!(
            snapshot.patched(&plan, &edit).is_none(),
            "weakening hardening edit was accepted: {after}"
        );
    }

    Ok(())
}

struct HardenModel {
    turn: usize,
    probe: String,
}

impl Model for HardenModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => json!({"finding":{"title":"upper bound","probe":self.probe}}),
                1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                3 => {
                    let idle = format!("{EQUAL}\n  expect(1).toBe(1)");
                    edits(&[FIX, [TEST, EQUAL, &idle]])
                }
                4 => {
                    repairs::corrected(&q, ERGO, "expect(1).toBe(1)", "reverted")?;
                    let bound = format!("{EQUAL}\n  expect(clampToMaximum(20, 10)).toBe(10)");
                    let spec = "INVARIANT: base\nINVARIANT: clamp_min";
                    edits(&[
                        FIX,
                        [TEST, EQUAL, &bound],
                        ["spec/invariant.txt", "INVARIANT: base", spec],
                    ])
                }
                _ => bail!("unexpected hardening turn {turn}"),
            };
            Ok(response(pair::answer(&merge_payload(&q)?, answer)))
        })
    }
}
