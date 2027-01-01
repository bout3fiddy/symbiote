use super::*;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use symbiote_core::line::{IDLE_MAX, Rank};
use symbiote_engine::callback::Answer;
use symbiote_engine::line::{AGENT, Body, Bug, Find, IDLE};
use symbiote_engine::now_ms;
use symbiote_engine::process::Ran;
use symbiote_providers::idle::{self, Idle};
use symbiote_providers::sandbox::{Local, Unavailable};

const WORDS: &str = "Two entries that are taken back at once leave a sum of 1";
const DEADLINE_SECS: usize = 240;
const POLL: Duration = Duration::from_millis(20);
const POLLS_MAX: usize = 15_000;
const POLLS_EMPTY: usize = 60;
const ENDED_MAX: Duration = Duration::from_secs(1);
static FINISHED: AtomicUsize = AtomicUsize::new(0);
static DROPS: AtomicUsize = AtomicUsize::new(0);
static STUCK: AtomicBool = AtomicBool::new(false);
static BLOCK: AtomicUsize = AtomicUsize::new(0);
static ENTERED: AtomicBool = AtomicBool::new(false);
const SLOW: &str = ">started; for _ in $(seq 1000); do [ -e ended ] && break; sleep 0.02; done; ";
const FINDS: &str = "SELECT record FROM line
    WHERE kind = 'bug' AND added_by = 'idle' AND state <> 'done' ORDER BY id";
const CLOSE: &str =
    "UPDATE line SET state = 'done', outcome = ?1, added_by = ?2 WHERE added_by = 'idle'";

static ROOM: Room = Room::new();

pub(super) fn replay() -> Result<()> {
    let (dir, folder) = (tempdir()?, tempdir()?);
    let repo = init(dir.path(), sample(Runtime::Python))?;
    let seat = Seat {
        repo: &repo,
        folder: folder.path(),
    };
    unasked(&seat).context("no command, or a busy machine")?;
    found(&seat).context("a find")?;
    in_time(&seat).context("one deadline")?;
    ended(&seat).context("ended without a wait")?;
    stopped(&seat).context("stopped at a bad moment")?;
    answered(&seat).context("a find that was answered")?;
    kept(&seat).context("one after another")?;
    crowded(&seat).context("no place left")?;
    broken(&seat).context("a broken command")?;
    moved(&seat).context("another commit")
}

pub(super) struct Room {
    pub(super) made: AtomicUsize,
    calls: AtomicUsize,
    ended: AtomicUsize,
    copy: AtomicUsize,
    given: [AtomicUsize; 2],
    is_busy: AtomicBool,
}

impl Room {
    pub(super) const fn new() -> Self {
        Self {
            made: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            ended: AtomicUsize::new(0),
            copy: AtomicUsize::new(usize::MAX),
            given: [const { AtomicUsize::new(0) }; 2],
            is_busy: AtomicBool::new(false),
        }
    }

    pub(super) fn is_left(&self) -> bool {
        let nr = self.copy.load(Ordering::Relaxed);
        FOLDERS
            .project(&format!("temp-{}-{nr}", std::process::id()))
            .exists()
    }

    fn stays_empty(&self) -> bool {
        let is_left = |_| {
            let is_left = self.is_left();
            std::thread::sleep(POLL);
            is_left
        };
        !(0..POLLS_EMPTY).any(is_left)
    }
}

impl Machine for Room {
    fn check_room(&self) -> (u64, u64) {
        const TWO_CHECKS: u64 = 8704 * 1024 * 1024;
        (TWO_CHECKS, TWO_CHECKS)
    }

    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        assert!(
            args != ["list"] || !copies::FULL.get(),
            "swept on the service loop"
        );
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let ["from", _, name] = args {
            let nr = name.rsplit('-').next().context("no number")?;
            self.copy.store(nr.parse()?, Ordering::Relaxed);
            self.made.fetch_add(1, Ordering::Relaxed);
        }
        if args[0] == "idle" {
            let turn = self.ended.load(Ordering::Relaxed).min(1);
            self.given[turn].store(args[3].parse()?, Ordering::Relaxed);
        }
        let is_busy = args[0] == "idle" && self.is_busy.load(Ordering::Relaxed);
        let ran = if is_busy {
            Ran {
                code: 75,
                head: vec![],
                tail: vec![],
                size: 0,
            }
        } else {
            FOLDERS.call(args, input, kept, secs)?
        };
        if args[0] == "idle" {
            self.ended.fetch_add(1, Ordering::Relaxed);
        }
        Ok(ran)
    }
}

pub(super) fn until(what: &str, is_so: impl Fn() -> bool) -> Result<()> {
    let is_so = |_| {
        std::thread::sleep(POLL);
        is_so()
    };
    ensure!((0..POLLS_MAX).any(is_so), "waited in vain: {what}");
    Ok(())
}

pub(super) fn prepare(repo: &Repo) -> Result<Plan> {
    let plan = repo.plan(repo.discover(None)?, Runtime::Python)?;
    let snapshot = repo.snapshot(&plan)?;
    Local(&FOLDERS, || false).prepare(&plan, &snapshot)?;
    Ok(plan)
}

pub(super) fn heard(repo: &Repo, plan: &Plan, find: Find) -> Result<()> {
    let command = ["true".into()];
    repo.heard((&command, &plan.base.head), Answer::Found(find))
}

pub(super) fn set(repo: &Repo, folder: &Path, command: &str) -> Result<()> {
    let command = format!("cd {} && {command}", folder.display());
    let policy = folder.join("policy.json");
    fs::write(&policy, json!({"idle":["sh","-c",command]}).to_string())?;
    repo.policy(Some(&policy)).map(drop)
}

pub(super) fn says(folder: &Path, name: &str, key: &str, how: (&str, &str, i32)) -> Result<()> {
    let (before, replay, code) = how;
    let replay = format!("cd {} && {replay}", folder.display());
    let line = json!({"key":key,"words":WORDS,"replay":replay,"commit":"0"});
    let script = format!("{before}echo noise\necho '{line}'\nexit {code}\n");
    fs::write(folder.join(name), script).map_err(Into::into)
}

pub(super) fn finds(repo: &Repo) -> Result<Vec<Row>> {
    let finds = repo.read::<Row>(FINDS, [])?;
    assert!(finds.iter().all(|row| row.words == WORDS));
    Ok(finds)
}

struct Watched;

impl Drop for Watched {
    fn drop(&mut self) {
        FINISHED.fetch_add(1, Ordering::Release);
    }
}

impl Machine for Watched {
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        thread_local! { static EXIT: Watched = const { Watched }; }
        EXIT.with(|_| ());
        if args[0] == "drop" {
            let stuck = STUCK.load(Ordering::Acquire);
            DROPS.fetch_add(1, Ordering::Release);
            if stuck {
                until("cleanup released", || !STUCK.load(Ordering::Acquire))?;
                bail!("it is in use");
            }
        }
        let ran = ROOM.call(args, input, kept, secs)?;
        let block = BLOCK.load(Ordering::Acquire);
        if block > 0 {
            let between = block == 2;
            let turn = if between { "drop" } else { "from" };
            if args[0] == turn && !ENTERED.swap(true, Ordering::AcqRel) {
                until("worker released", || BLOCK.load(Ordering::Acquire) == 0)?;
            }
        }
        Ok(ran)
    }
}

static WATCHED: Watched = Watched;

struct Seat<'a> {
    repo: &'a Repo,
    folder: &'a Path,
}

impl Seat<'_> {
    fn finds(&self, key: &str) -> Result<()> {
        says(self.folder, "idle", key, ("", "sh replay", 1))?;
        says(self.folder, "replay", key, ("", "true", 1))
    }

    fn start(&self) -> Result<Option<Idle>> {
        ROOM.ended.store(0, Ordering::Relaxed);
        FINISHED.store(0, Ordering::Release);
        DROPS.store(0, Ordering::Release);
        idle::start(&WATCHED, self.repo, None, false)
    }

    fn begin(&self) -> Result<Idle> {
        self.start()?.context("never started")
    }

    fn rests(&self) -> Result<bool> {
        let calls = ROOM.calls.load(Ordering::Relaxed);
        let is_resting = self.start()?.is_none();
        assert!(!is_resting || calls == ROOM.calls.load(Ordering::Relaxed));
        Ok(is_resting)
    }

    fn once(&self, turns: usize) -> Result<()> {
        let before = finds(self.repo)?.len();
        let calls = ROOM.calls.load(Ordering::Relaxed);
        let mut idle = self.begin()?;
        until("an answer", || {
            let is_done = ROOM.ended.load(Ordering::Relaxed) == turns;
            is_done
                && !ROOM.is_left()
                && ROOM.calls.load(Ordering::Relaxed) > calls
                && FINISHED.load(Ordering::Acquire) == 1
        })?;
        assert_eq!(finds(self.repo)?.len(), before, "added beside its owner");
        ensure!(ROOM.ended.load(Ordering::Relaxed) == turns, "ran on");
        ensure!(idle.hear(self.repo)?, "still at it");
        Ok(())
    }

    fn status(&self) -> Result<Option<Value>> {
        let mut report = self.repo.report(1)?;
        let told = report["attention"].as_array().context("no attention")?;
        let is_told = told.contains(&json!("idle_broken"));
        let idle = report.as_object_mut().and_then(|all| all.remove("idle"));
        assert_eq!(idle.is_some(), is_told);
        Ok(idle)
    }
}

fn unasked(seat: &Seat<'_>) -> Result<()> {
    let repo = seat.repo;
    prepare(repo)?;
    fs::create_dir_all(&repo.state_dir)?;
    fs::write(
        repo.state_dir.join("idle.json"),
        r#"{"commit":"0","command":[]}"#,
    )?;
    assert!(seat.rests()?, "ran without a policy");
    assert_eq!(seat.status()?, None);
    let policy = json!(repo.policy(None)?);
    assert_eq!(policy.get("idle"), None, "a new field for everybody");
    seat.finds("a sum")?;
    set(repo, seat.folder, "sh idle")?;
    assert!(json!(repo.policy(None)?)["idle"].is_array(), "not shown");
    let stored = std::io::read_to_string(fs::File::open(repo.state_dir.join("policy.json"))?)?;
    assert!(!stored.contains("idle"), "an older release cannot read it");
    ROOM.is_busy.store(true, Ordering::Relaxed);
    let busy = seat.once(1).expect_err("ran on a busy machine");
    let why = busy.downcast_ref::<Unavailable>();
    assert_eq!(why, Some(&Unavailable::BUSY), "{busy:#}");
    ROOM.is_busy.store(false, Ordering::Relaxed);
    assert_eq!((seat.status()?, finds(repo)?.len()), (None, 0));
    Ok(())
}

fn found(seat: &Seat<'_>) -> Result<()> {
    let repo = seat.repo;
    seat.once(2)?;
    let first = finds(repo)?.remove(0);
    let claim = "SELECT same FROM line WHERE id = ?1";
    let same = repo.read::<Vec<String>>(claim, [first.id])?.remove(0);
    let [_, key, commit, replay] = &same[..] else {
        bail!("whose find is it: {same:?}");
    };
    assert_eq!((&**key, commit), ("a sum", &repo.base()?.head));
    assert!(replay.ends_with("&& sh replay"), "nobody can run it again");
    assert_eq!(
        json!(first.body)["body"],
        json!(Body::Bug(Bug::default()))["body"]
    );
    let offered = repo.offered(now_ms()?)?;
    let row = offered.iter().find(|row| row.id == first.id);
    let row = row.context("not offered")?;
    assert!(row.is_idle && row.rank == Rank::Own);
    seat.once(2)?;
    assert_eq!(finds(repo)?.len(), 1, "the same find twice");
    seat.finds("another sum")?;
    for (key, code) in [("a sum", 1), ("another sum", 0)] {
        says(seat.folder, "replay", key, ("", "true", code))?;
        seat.once(2)?;
        assert_eq!(finds(repo)?.len(), 1, "a find that did not come again");
        assert_eq!(seat.status()?, None);
    }
    Ok(())
}

fn in_time(seat: &Seat<'_>) -> Result<()> {
    seat.finds("a sum")?;
    says(
        seat.folder,
        "idle",
        "a sum",
        ("sleep 1.1; ", "sh replay", 1),
    )?;
    seat.once(2)?;
    let [first, again] = [0, 1].map(|turn| ROOM.given[turn].load(Ordering::Relaxed));
    assert!(first <= DEADLINE_SECS && again < first, "{first}, {again}");
    Ok(())
}

fn ended(seat: &Seat<'_>) -> Result<()> {
    let before = finds(seat.repo)?.len();
    says(seat.folder, "idle", "a late sum", (SLOW, "sh replay", 1))?;
    for is_stuck in [false, true] {
        let idle = seat.begin()?;
        let mark = seat.folder.join("started");
        until("script start", || mark.exists())?;
        assert!(ROOM.is_left());
        fs::remove_file(mark)?;
        STUCK.store(is_stuck, Ordering::Release);
        let started = Instant::now();
        drop(idle);
        assert!(started.elapsed() < ENDED_MAX, "somebody waited for it");
        if !is_stuck {
            until("no copy", || !ROOM.is_left())?;
            assert_eq!(ROOM.ended.load(Ordering::Relaxed), 0);
        }
        fs::write(seat.folder.join("ended"), "")?;
        until("its end", || ROOM.ended.load(Ordering::Relaxed) == 1)?;
        until("both deletions", || DROPS.load(Ordering::Acquire) == 2)?;
        STUCK.store(false, Ordering::Release);
        until("both exits", || FINISHED.load(Ordering::Acquire) == 2)?;
        assert_eq!(ROOM.is_left(), is_stuck);
        fs::remove_file(seat.folder.join("ended"))?;
        assert_eq!(finds(seat.repo)?.len(), before, "nobody waits for this");
    }
    Ok(())
}

fn stopped(seat: &Seat<'_>) -> Result<()> {
    let folder = seat.folder;
    says(folder, "idle", "a sum", (">ran; ", ">again; sh replay", 1))?;
    for is_between in [false, true] {
        let made = ROOM.made.load(Ordering::Relaxed);
        ENTERED.store(false, Ordering::Release);
        BLOCK.store(1 + usize::from(is_between), Ordering::Release);
        let idle = seat.begin()?;
        until("copy prepared", || ENTERED.load(Ordering::Acquire))?;
        assert_eq!(ROOM.ended.load(Ordering::Relaxed), usize::from(is_between));
        assert_ne!(ROOM.is_left(), is_between);
        drop(idle);
        until("cleanup exit", || FINISHED.load(Ordering::Acquire) == 1)?;
        BLOCK.store(0, Ordering::Release);
        until("worker exit", || FINISHED.load(Ordering::Acquire) == 2)?;
        assert_eq!(DROPS.load(Ordering::Acquire), 2);
        assert_eq!(ROOM.made.load(Ordering::Relaxed), made + 1);
        assert!(!ROOM.is_left(), "left a copy");
        let ran = ["ran", "again"].map(|name| folder.join(name).exists());
        assert_eq!(ran, [is_between, false], "started after a stop");
    }
    Ok(())
}

fn answered(seat: &Seat<'_>) -> Result<()> {
    seat.finds("a sum")?;
    for (outcome, by) in [("stale", IDLE), ("landed", IDLE), ("refuted", AGENT)] {
        assert!(seat.repo.write(CLOSE, [outcome, by])? > 0);
        another(seat.repo, outcome)?;
        prepare(seat.repo)?;
        seat.once(2)?;
        assert_eq!(finds(seat.repo)?.len(), 0, "{outcome}, and it is back");
    }
    Ok(())
}

fn kept(seat: &Seat<'_>) -> Result<()> {
    let ran = seat.folder.join("runs");
    ROOM.is_busy.store(true, Ordering::Relaxed);
    fs::write(seat.folder.join("idle"), "echo >>runs\n")?;
    let is_over = AtomicBool::new(false);
    let runs = || fs::metadata(&ran).map_or(0, |runs| runs.len());
    std::thread::scope(|scope| {
        let keeper = scope.spawn(|| {
            let is_over = || is_over.load(Ordering::Relaxed);
            idle::keep(&ROOM, (seat.repo, None), is_over);
        });
        let kept = (|| -> Result<()> {
            let last = seat.repo.state_dir.join("idle-turn");
            until("a turn on a busy machine", || last.exists())?;
            assert_eq!(runs(), 1);
            fs::File::open(last)?.set_modified(std::time::UNIX_EPOCH)?;
            until("another hour on a busy machine", || runs() > 1)?;
            ROOM.is_busy.store(false, Ordering::Relaxed);
            until("a spare turn", || runs() > 2)?;
            fs::write(seat.folder.join("idle"), format!("{SLOW}\n"))?;
            std::thread::sleep(MOMENT);
            until("a copy", || ROOM.is_left())?;
            let paused = Instant::now();
            seat.repo.pause(true)?;
            until("no copy", || !ROOM.is_left())?;
            assert!(paused.elapsed() < ENDED_MAX, "a pause did not end it");
            assert!(ROOM.stays_empty(), "ran while paused");
            seat.repo.pause(false)?;
            until("a copy again", || ROOM.is_left())
        })();
        let started = Instant::now();
        is_over.store(true, Ordering::Relaxed);
        keeper.join().expect("the keeper panicked");
        assert!(started.elapsed() < ENDED_MAX, "a stop waited for it");
        kept?;
        fs::write(seat.folder.join("ended"), "")?;
        until("no copy", || !ROOM.is_left())?;
        fs::remove_file(seat.folder.join("ended")).map_err(Into::into)
    })
}

fn another(repo: &Repo, name: &str) -> Result<()> {
    fs::write(repo.root.join(name), name)?;
    repo.git(&["add", name])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", name])
        .map(drop)
}

fn crowded(seat: &Seat<'_>) -> Result<()> {
    let repo = seat.repo;
    let plan = repo.plan(repo.discover(None)?, Runtime::Python)?;
    for nr in 0..IDLE_MAX {
        let find = Find {
            key: nr.to_string(),
            words: WORDS.into(),
            replay: "true".into(),
            commit: None,
        };
        heard(repo, &plan, find)?;
    }
    assert_eq!(finds(repo)?.len(), IDLE_MAX as usize);
    assert!(seat.rests()?, "ran with every place taken");
    assert!(repo.errand(None, true)?.is_some(), "lost the hourly turn");
    repo.write(CLOSE, ["refuted", IDLE]).map(drop)
}

fn broken(seat: &Seat<'_>) -> Result<()> {
    let line = json!({"key":"k","words":WORDS,"replay":"no-such-command"});
    let list = json!(["k", WORDS, "true", null]);
    let more = json!({"key":"k","words":WORDS,"replay":"true","seed":7});
    let empty = json!({"key":" ","words":WORDS,"replay":"true"});
    let nul = json!({"key":"k","words":WORDS,"replay":"true\0"});
    let odd = [
        &br#"{"key":""#[..],
        &[255],
        br#"","words":"w","replay":"true"}"#,
    ]
    .concat();
    for (nr, (last, code, turns)) in [
        (b"no such script".to_vec(), "exit 3", 1),
        (b"nothing to say".to_vec(), "exit 1", 1),
        (list.to_string().into(), "exit 1", 1),
        (more.to_string().into(), "exit 1", 1),
        (empty.to_string().into(), "exit 1", 1),
        (nul.to_string().into(), "exit 1", 1),
        (odd, "exit 1", 1),
        (format!("{line}\nbye").into(), "exit 1", 1),
        (line.to_string().into(), "exit 2", 1),
        (line.to_string().into(), "exit 124", 1),
        (line.to_string().into(), "exit 137", 1),
        (line.to_string().into(), "exit 1", 2),
    ]
    .into_iter()
    .enumerate()
    {
        let script = [b"echo '", &last[..], b"'\n", code.as_bytes()].concat();
        let last = String::from_utf8_lossy(&last);
        fs::write(seat.folder.join("idle"), script)?;
        set(seat.repo, seat.folder, &format!("exec sh idle {nr}"))?;
        assert_eq!(seat.status()?, None, "told of another command");
        seat.once(turns)?;
        let told = seat.status()?;
        let told = told.with_context(|| format!("never told of {last}, {code}"))?;
        assert_eq!(told["code"] == 127, turns == 2, "{told}");
        let said = json!(format!("{last}\n"));
        assert!(turns == 2 || told["said"] == said, "{told}");
        assert!(seat.rests()?, "ran a broken command again");
    }
    assert!(finds(seat.repo)?.is_empty());
    let path = seat.repo.state_dir.join("idle.json");
    let mut old: Value = serde_json::from_reader(fs::File::open(&path)?)?;
    old["at_ms"] = json!(now_ms()? - 3_600_000);
    fs::write(&path, old.to_string())?;
    assert_eq!(seat.status()?, None, "rests for more than an hour");
    let idle = seat.start()?.context("rests for more than an hour")?;
    until("expired command", || FINISHED.load(Ordering::Acquire) == 1)?;
    drop(idle);
    Ok(())
}

fn moved(seat: &Seat<'_>) -> Result<()> {
    let repo = seat.repo;
    seat.once(2)?;
    another(repo, "more")?;
    assert_eq!(seat.status()?, None, "told of an old commit");
    let mut idle = seat.start()?.context("nothing to run")?;
    let early = (0..POLLS_MAX).find_map(|_| {
        std::thread::sleep(POLL);
        idle.hear(repo).err()
    });
    let early = early.context("ran before its copy was prepared")?;
    assert_eq!(early.downcast_ref(), Some(&Unavailable::BUSY), "{early:#}");
    prepare(repo)?;
    seat.once(2)?;
    assert!(seat.status()?.is_some(), "never tried the new commit");
    Ok(())
}
