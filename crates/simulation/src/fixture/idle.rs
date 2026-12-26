use super::*;
use crate::pace::Offer;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use symbiote_core::line::{IDLE_MAX, Rank};
use symbiote_core::request::Charge;
use symbiote_engine::callback::Answer;
use symbiote_engine::line::Find;
use symbiote_engine::now_ms;
use symbiote_engine::process::Ran;
use symbiote_providers::budget::Pace;
use symbiote_providers::idle::{self, Idle};
use symbiote_providers::sandbox::{Local, Unavailable};

const WORDS: &str = "Two entries that are taken back at once leave a sum of 1";
const LONG: u64 = 3_000_000_000;
const SHORT: u64 = 2_600_000_000;
const LEAST_MS: u64 = 150_000;
const POLL: Duration = Duration::from_millis(20);
const POLLS_MAX: usize = 1500;
const POLLS_EMPTY: usize = 60;
const ENDED_MAX: Duration = Duration::from_secs(2);
const STUCK_MAX: Duration = Duration::from_secs(7);
const SLOW: &str = "for _ in $(seq 1000); do [ -e ended ] && break; sleep 0.02; done; ";
const FINDS: &str = "SELECT record FROM line
    WHERE kind = 'bug' AND added_by = 'idle' AND state <> 'done' ORDER BY id";
const CLOSE: &str = "UPDATE line SET state = 'done', outcome = ?1 WHERE added_by = 'idle'";

static ROOM: Room = Room::new();

pub(super) fn replay() -> Result<()> {
    let (dir, home, folder) = (tempdir()?, tempdir()?, tempdir()?);
    let repo = init(dir.path(), sample(Runtime::Python))?;
    let seat = Seat {
        repo: &repo,
        folder: folder.path(),
        pace: spent(home.path(), LONG)?,
    };
    unasked(&seat).context("nothing to do")?;
    found(&seat).context("a find")?;
    ended(&seat).context("ended for a step")?;
    stopped(&seat).context("stopped at a bad moment")?;
    answered(&seat).context("a find that was answered")?;
    crowded(&seat).context("no place left")?;
    broken(&seat).context("a broken command")?;
    moved(&seat).context("another commit")
}

pub(super) struct Room {
    pub(super) made: AtomicUsize,
    calls: AtomicUsize,
    ended: AtomicUsize,
    copy: AtomicUsize,
    is_busy: AtomicBool,
    is_slow: AtomicBool,
    is_stuck: AtomicBool,
}

impl Room {
    pub(super) const fn new() -> Self {
        Self {
            made: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            ended: AtomicUsize::new(0),
            copy: AtomicUsize::new(usize::MAX),
            is_busy: AtomicBool::new(false),
            is_slow: AtomicBool::new(false),
            is_stuck: AtomicBool::new(false),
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
    fn call(&self, args: &[&str], input: Vec<u8>, kept: [usize; 2], secs: u64) -> Result<Ran> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let ["from", _, name] = args {
            let nr = name.rsplit('-').next().context("no number")?;
            self.copy.store(nr.parse()?, Ordering::Relaxed);
            self.made.fetch_add(1, Ordering::Relaxed);
        }
        if ["from", "idle"].contains(&args[0]) && self.is_slow.load(Ordering::Relaxed) {
            std::thread::sleep(MOMENT * 2);
        }
        let is_stuck = args[0] == "drop" && self.is_stuck.load(Ordering::Relaxed);
        ensure!(!is_stuck, "it is in use");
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

pub(super) fn spent(home: &Path, nano_usd: u64) -> Result<Pace> {
    let pace = Pace::acquire_in(home, None)?;
    let sent = pace.send("any", None)?.ok().context("held back")?;
    pace.settle(&sent, &Charge::Answered(nano_usd))?;
    Pace::acquire_in(home, Some(Box::new(Offer::Free)))
}

pub(super) fn prepare(repo: &Repo) -> Result<Plan> {
    let plan = repo.plan(repo.discover(None)?, Runtime::Python)?;
    let snapshot = repo.snapshot(&plan)?;
    Local(&FOLDERS).prepare(&plan, &snapshot)?;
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

struct Seat<'a> {
    repo: &'a Repo,
    folder: &'a Path,
    pace: Pace,
}

impl Seat<'_> {
    fn finds(&self, key: &str) -> Result<()> {
        says(self.folder, "idle", key, ("", "sh replay", 1))?;
        says(self.folder, "replay", key, ("", "true", 7))
    }

    fn start(&self, pace: &Pace, wait_ms: u64) -> Result<Option<Idle>> {
        ROOM.ended.store(0, Ordering::Relaxed);
        idle::start(&ROOM, (self.repo, None, 1), (pace, wait_ms))
    }

    fn begin(&self) -> Result<Idle> {
        let idle = self.start(&self.pace, LEAST_MS)?;
        idle.context("never started")
    }

    fn rests(&self) -> Result<bool> {
        let calls = ROOM.calls.load(Ordering::Relaxed);
        let is_resting = self.start(&self.pace, LEAST_MS)?.is_none();
        assert!(!is_resting || calls == ROOM.calls.load(Ordering::Relaxed));
        Ok(is_resting)
    }

    fn once(&self, turns: usize) -> Result<()> {
        let before = finds(self.repo)?.len();
        let calls = ROOM.calls.load(Ordering::Relaxed);
        let mut idle = self.begin()?;
        until("an answer", || {
            let is_done = ROOM.ended.load(Ordering::Relaxed) == turns;
            is_done && !ROOM.is_left() && ROOM.calls.load(Ordering::Relaxed) > calls
        })?;
        std::thread::sleep(MOMENT);
        assert_eq!(finds(self.repo)?.len(), before, "added beside the loop");
        ensure!(ROOM.ended.load(Ordering::Relaxed) == turns, "ran on");
        idle.hear(self.repo)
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
    report(repo, "It says too much", None, None)?;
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
    let home = tempdir()?;
    let later = Pace::acquire_in(home.path(), Some(Box::new(Offer::Delayed)))?;
    let soon = spent(home.path(), SHORT)?;
    assert!(later.wait_ms > soon.wait_ms && soon.wait_ms > 0);
    for (pace, wait_ms, why) in [
        (&later, later.wait_ms, "a wait for others"),
        (&soon, soon.wait_ms, "a short wait"),
        (&seat.pace, LEAST_MS - 1, "a short rest of a long wait"),
    ] {
        assert!(seat.start(pace, wait_ms)?.is_none(), "ran in {why}");
    }
    let later = "UPDATE line SET after_ms = ?1 WHERE state = 'waiting'";
    repo.write(later, [now_ms()? + 3_600_000])?;
    assert!(seat.rests()?, "ran though nothing waits");
    let hunt = "INSERT INTO line (kind, words, body, same, added_by)
        VALUES ('files', 'x', '{}', 'x', 'x')";
    assert_eq!(repo.write(hunt, [])?, 1);
    let is_due = |hunts| Ok::<_, anyhow::Error>(repo.errand(None, hunts)?.is_some());
    assert_eq!((is_due(0)?, is_due(1)?), (false, true), "hunts of a day");
    repo.write("DELETE FROM line WHERE kind = 'files'", [])?;
    repo.write(later, [0])?;
    assert_eq!(ROOM.calls.load(Ordering::Relaxed), 0);
    ROOM.is_busy.store(true, Ordering::Relaxed);
    let busy = seat.once(1).expect_err("ran on a busy machine");
    assert!(busy.is::<Unavailable>(), "{busy:#}");
    ROOM.is_busy.store(false, Ordering::Relaxed);
    assert_eq!((seat.status()?, finds(repo)?.len()), (None, 0));
    Ok(())
}

fn found(seat: &Seat<'_>) -> Result<()> {
    let repo = seat.repo;
    seat.once(2)?;
    let first = finds(repo)?.remove(0);
    let [key, commit, replay] = first.bug()?.idle.as_ref().context("whose find is it")?;
    assert_eq!((&**key, commit), ("a sum", &repo.base()?.head));
    assert!(replay.ends_with("&& sh replay"), "nobody can run it again");
    let offered = repo.offered(now_ms()?)?;
    let row = offered.iter().find(|row| row.id == first.id);
    let row = row.context("not offered")?;
    assert!(row.is_idle && row.rank == Rank::Own && offered[0].rank == Rank::Report);
    let test = "UPDATE line SET body = json_set(body, '$.target', 'by hand') WHERE id = ?1";
    assert_eq!(repo.write(test, [first.id])?, 1);
    seat.once(2)?;
    let [again] = &finds(repo)?[..] else {
        bail!("the same find twice");
    };
    let target = again.bug()?.target.as_deref();
    assert_eq!((again.id, target), (first.id, Some("by hand")));
    seat.finds("another sum")?;
    for (key, code) in [("a sum", 1), ("another sum", 0)] {
        says(seat.folder, "replay", key, ("", "true", code))?;
        seat.once(2)?;
        assert_eq!(finds(repo)?.len(), 1, "a find that did not come again");
        assert_eq!(seat.status()?, None);
    }
    Ok(())
}

fn ended(seat: &Seat<'_>) -> Result<()> {
    let before = finds(seat.repo)?.len();
    seat.finds("a late sum")?;
    says(seat.folder, "idle", "a late sum", (SLOW, "sh replay", 1))?;
    for (is_stuck, limit) in [(false, ENDED_MAX), (true, STUCK_MAX)] {
        let mut idle = seat.begin()?;
        until("a copy", || ROOM.is_left())?;
        std::thread::sleep(MOMENT);
        ROOM.is_stuck.store(is_stuck, Ordering::Relaxed);
        let started = Instant::now();
        idle.end();
        assert!(started.elapsed() < limit, "a step waited for it");
        assert!(is_stuck || ROOM.stays_empty(), "left a copy");
        assert_eq!(ROOM.ended.load(Ordering::Relaxed), 0);
        ROOM.is_stuck.store(false, Ordering::Relaxed);
        fs::write(seat.folder.join("ended"), "")?;
        let turns = 1 + usize::from(is_stuck);
        until("its end", || {
            ROOM.ended.load(Ordering::Relaxed) == turns && !ROOM.is_left()
        })?;
        fs::remove_file(seat.folder.join("ended"))?;
        std::thread::sleep(MOMENT);
        assert_eq!(finds(seat.repo)?.len(), before, "nobody waits for this");
    }
    Ok(())
}

fn stopped(seat: &Seat<'_>) -> Result<()> {
    let folder = seat.folder;
    says(folder, "idle", "a sum", (">ran; ", ">again; sh replay", 1))?;
    ROOM.is_slow.store(true, Ordering::Relaxed);
    for is_between in [false, true] {
        let idle = seat.begin()?;
        until("the moment", || {
            let is_after = ROOM.ended.load(Ordering::Relaxed) == 1;
            is_after == is_between && ROOM.is_left() != is_between
        })?;
        drop(idle);
        assert!(ROOM.stays_empty(), "left a copy");
        let ran = ["ran", "again"].map(|name| folder.join(name).exists());
        assert_eq!(ran, [is_between, false], "started after a stop");
    }
    ROOM.is_slow.store(false, Ordering::Relaxed);
    Ok(())
}

fn answered(seat: &Seat<'_>) -> Result<()> {
    seat.finds("a sum")?;
    for (outcome, count) in [("stale", 1), ("landed", 1), ("refuted", 0)] {
        assert!(seat.repo.write(CLOSE, [outcome])? > 0);
        seat.once(2)?;
        assert_eq!(finds(seat.repo)?.len(), 0, "{outcome}, and the same commit");
        another(seat.repo, outcome)?;
        prepare(seat.repo)?;
        seat.once(2)?;
        assert_eq!(
            finds(seat.repo)?.len(),
            count,
            "{outcome}, and a new commit"
        );
    }
    Ok(())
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
    for nr in 1..IDLE_MAX {
        let find = Find {
            key: nr.to_string(),
            words: WORDS.into(),
            replay: "true".into(),
            commit: None,
        };
        heard(repo, &plan, find)?;
    }
    seat.finds("the last")?;
    seat.once(2)?;
    assert_eq!(finds(repo)?.len(), IDLE_MAX as usize);
    assert!(seat.rests()?, "ran with every place taken");
    repo.write(CLOSE, ["refuted"]).map(drop)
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
        (list.to_string().into(), "exit 1", 1),
        (more.to_string().into(), "exit 1", 1),
        (empty.to_string().into(), "exit 1", 1),
        (nul.to_string().into(), "exit 1", 1),
        (odd, "exit 1", 1),
        (format!("{line}\nbye").into(), "exit 1", 1),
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
    Ok(())
}

fn moved(seat: &Seat<'_>) -> Result<()> {
    let repo = seat.repo;
    another(repo, "more")?;
    assert_eq!(seat.status()?, None, "told of an old commit");
    assert!(seat.once(0).is_err(), "another commit's copy");
    prepare(repo)?;
    seat.once(2)?;
    assert!(seat.status()?.is_some(), "never tried the new commit");
    Ok(())
}
