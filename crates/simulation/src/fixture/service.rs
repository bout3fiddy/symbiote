use super::*;
use crate::pace::Offer;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};
use symbiote_core::accept::{Gate, Merge};
use symbiote_core::request::Charge;
use symbiote_core::schedule::{DELIVERY_WAIT_SECS, RESUME_SECS};
use symbiote_engine::acceptance::{Bundle, Policy, Remote, SignIn};
use symbiote_engine::{Origin, Sheet, State, Work};
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::sandbox::Unavailable;
use symbiote_service::{DAY_SECS, Host, Settings, notify, notify_all};

const EVENTS_MAX: usize = 512;
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
const POLLS_MAX: usize = 3_000;
static STOP: AtomicBool = AtomicBool::new(false);

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Python);
    woken().context("a notice")?;
    single(case).context("a single round")?;
    unattended(case).context("rounds without a code host")?;
    muddled(case).context("a round that breaks off")?;
    handed_in(case).context("a bug handed in during a long hunt")?;
    delivered(case).context("rounds with a code host")
}

#[derive(Default)]
struct Switches {
    is_down: AtomicBool,
    is_spent: AtomicBool,
    is_red: AtomicBool,
    is_reachable: AtomicBool,
    logins: AtomicU64,
    revision: AtomicU64,
    is_muddled: AtomicBool,
    is_fruitless: AtomicBool,
    is_mute: AtomicBool,
    is_held: AtomicBool,
}

struct Stage {
    home: PathBuf,
    case: Sample,
    upstream: Upstream,
    told: SyncSender<Value>,
}

impl Stage {
    fn new(repo: &Arc<Repo>, home: &Path, is_down: bool) -> (Self, Receiver<Value>) {
        STOP.store(false, Ordering::Relaxed);
        let (told, heard) = sync_channel(EVENTS_MAX);
        let switches = Arc::new(Switches::default());
        switches.is_down.store(is_down, Ordering::Relaxed);
        let upstream = Upstream {
            repo: repo.clone(),
            switches,
        };
        let stage = Self {
            home: home.to_owned(),
            case: sample(Runtime::Python),
            upstream,
            told,
        };
        (stage, heard)
    }
}

impl Host for Stage {
    type Access = Door;

    fn access(&self) -> Door {
        Door(self.upstream.clone())
    }

    fn pace(&self) -> Result<Pace> {
        let switches = &self.upstream.switches;
        let offer = if switches.is_down.load(Ordering::Relaxed) {
            Offer::Blocked
        } else if switches.is_spent.load(Ordering::Relaxed) {
            Offer::Delayed
        } else {
            Offer::Free
        };
        Pace::acquire_in(&self.home, Some(Box::new(offer)))
    }

    fn workers<'a>(&self, pace: &'a Pace) -> Result<impl Workers + 'a> {
        let team = Team {
            model: resume::AnyStage(self.case, "supported"),
            sandbox: early::Checks::new(self.case, early::Fault::None),
        };
        Ok(Shift(team, self.upstream.switches.clone(), pace))
    }

    fn sandbox(&self) -> impl Sandbox {
        early::Checks::new(self.case, early::Fault::None)
    }

    fn show(&self, event: Event) {
        self.report(json!(event));
    }

    fn report(&self, value: Value) {
        let sent = self.told.try_send(value);
        let is_full = matches!(sent, Err(TrySendError::Full(_)));
        assert!(!is_full, "the loop talks without end");
    }
}

struct Shift<'a, W>(W, Arc<Switches>, &'a Pace);

impl<W: Workers> Workers for Shift<'_, W> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let Self(team, switches, pace) = self;
        if matches!(step, Step::Hunt) {
            let is_free = |_| {
                std::thread::sleep(POLL);
                !switches.is_held.load(Ordering::Relaxed)
            };
            ensure!((0..POLLS_MAX).any(is_free), "held too long");
        }
        let sent = pace.send("any", sheet.origin.as_ref())?;
        let sent = sent.ok().context("held back")?;
        pace.settle(&sent, &Charge::Answered(1))?;
        if matches!(step, Step::Hunt) && switches.is_fruitless.swap(false, Ordering::Relaxed) {
            return Ok(Reply::Hunt(None));
        }
        if matches!(step, Step::Hunt) && switches.is_muddled.swap(false, Ordering::Relaxed) {
            return Ok(Reply::Judge(true));
        }
        if matches!(step, Step::Baseline) {
            return Ok(Reply::Baseline);
        }
        team.execute(step, plan, snapshot, sheet)
    }
    fn execute_both(
        &mut self,
        plan: &Plan,
        now: Work<'_>,
        next: Work<'_>,
    ) -> (Result<Reply>, Option<Result<Reply>>) {
        self.0.execute_both(plan, now, next)
    }
    fn ask_on(
        &mut self,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
        claim: &symbiote_core::Claim,
    ) -> Result<()> {
        ensure!(!self.1.is_mute.swap(false, Ordering::Relaxed), "no answer");
        self.0.ask_on(plan, snapshot, sheet, claim)
    }
}

struct Door(Upstream);

impl SignIn for Door {
    type Remote = Upstream;

    fn open(&mut self) -> Result<Upstream> {
        let switches = &self.0.switches;
        switches.logins.fetch_add(1, Ordering::Relaxed);
        let revision = switches.revision.load(Ordering::Relaxed);
        ensure!(revision > 0, "GitHub login expired");
        for _ in 0..POLLS_MAX {
            if switches.is_reachable.load(Ordering::Relaxed) {
                return Ok(self.0.clone());
            }
            std::thread::sleep(POLL);
        }
        bail!("GitHub never answered")
    }

    fn revision(&self) -> Result<u64> {
        Ok(self.0.switches.revision.load(Ordering::Relaxed))
    }
}

#[derive(Clone)]
struct Upstream {
    repo: Arc<Repo>,
    switches: Arc<Switches>,
}

impl Upstream {
    fn tip(&self, branch: &str) -> Result<Option<String>> {
        let name = format!("refs/heads/{branch}");
        let found = self.repo.git(&["ls-remote", "origin", &name])?;
        Ok(found.split_whitespace().next().map(str::to_owned))
    }

    fn push(&self, head: &str, branch: &str) -> Result<()> {
        let refs = format!("{head}:refs/heads/{branch}");
        self.repo.git(&["push", "-q", "origin", &refs])?;
        Ok(())
    }
}

impl Remote for Upstream {
    fn current(&mut self, policy: &Policy) -> Result<String> {
        if self.switches.is_down.swap(false, Ordering::Relaxed) {
            self.switches.is_reachable.store(false, Ordering::Relaxed);
            bail!("GitHub transport failed");
        }
        self.tip(&policy.branch)?.context("missing main")
    }
    fn stage(&mut self, _: &Policy, bundle: &Bundle) -> Result<String> {
        let parent = &bundle.ticket.base.head;
        let commit = ["commit-tree", &bundle.tree, "-p", parent, "-m", "fix"];
        self.repo.git(&commit)
    }
    fn publish(&mut self, _: &Policy, branch: &str, head: &str) -> Result<()> {
        self.push(head, branch)
    }
    fn branch(&mut self, _: &Policy, branch: &str) -> Result<Option<String>> {
        self.tip(branch)
    }
    fn checks(&mut self, _: &Policy, _: &str, _: &str) -> Result<Gate> {
        let is_red = self.switches.is_red.load(Ordering::Relaxed);
        Ok([Gate::Passed, Gate::Failed][usize::from(is_red)])
    }
    fn verify(&mut self, _: &Policy, head: &str, tree: &str, base: &str) -> Result<()> {
        let made = [format!("{head}^{{tree}}"), format!("{head}^")];
        let made = self.repo.git(&["rev-parse", &made[0], &made[1]])?;
        ensure!(made.split_whitespace().eq([tree, base]), "another commit");
        Ok(())
    }
    fn contains(&mut self, _: &Policy, head: &str, tip: &str) -> Result<bool> {
        Ok(self.repo.git(&["merge-base", head, tip])? == head)
    }
    fn merge(&mut self, policy: &Policy, head: &str) -> Result<Merge> {
        self.push(head, &policy.branch)?;
        Ok(Merge::Confirmed)
    }
    fn delete_branch(&mut self, _: &Policy, branch: &str) -> Result<()> {
        self.push("", branch)
    }
}

struct Loop<'a> {
    repo: &'a Repo,
    home: &'a Path,
    switches: &'a Switches,
    heard: Receiver<Value>,
}

impl Loop<'_> {
    fn until(&self, event: &str) -> Result<Value> {
        let deadline = Instant::now() + PATIENCE;
        for _ in 0..EVENTS_MAX {
            let left = deadline.saturating_duration_since(Instant::now());
            let told = self.heard.recv_timeout(left);
            let told = told.with_context(|| format!("never heard of {event}"))?;
            if told["event"] == event {
                return Ok(told);
            }
            ensure!(told["event"] != "controller_error", "failed before {event}");
        }
        bail!("talked without end about other things than {event}")
    }

    fn rests(&self) -> Result<bool> {
        let wait_secs = self.until("daily_limit")?["wait_secs"].as_u64();
        let wait_secs = wait_secs.context("missing wait")?;
        assert!((1..=DAY_SECS).contains(&wait_secs));
        Ok(wait_secs > DELIVERY_WAIT_SECS)
    }

    fn wake(&self) -> Result<()> {
        notify(self.home, self.repo)
    }

    fn nudge(&self) -> Result<()> {
        let socket = sockets(self.home)?.next().context("nobody listens")?;
        UnixDatagram::unbound()?.send_to(b"auth", socket)?;
        Ok(())
    }

    fn logins(&self) -> u64 {
        self.switches.logins.load(Ordering::Relaxed)
    }

    fn change(&self, edit: impl FnOnce(&mut State)) -> Result<()> {
        let _lock = self.repo.lock()?;
        let mut state = self.repo.state()?;
        edit(&mut state);
        self.repo.save(&state)?;
        self.wake()
    }
}

impl Drop for Loop<'_> {
    fn drop(&mut self) {
        STOP.store(true, Ordering::Relaxed);
        let _ = notify_all(self.home);
    }
}

fn settings(home: &Path) -> Settings {
    Settings {
        home: home.to_owned(),
        runtime: None,
        rounds_per_day: 1,
        interval_secs: DAY_SECS,
        once: false,
        auto_land: false,
        stop: || STOP.load(Ordering::Relaxed),
    }
}

fn attached(
    repo: &Arc<Repo>,
    is_down: bool,
    rounds_per_day: u32,
    act: impl FnOnce(&Loop<'_>) -> Result<()>,
) -> Result<()> {
    let home = tempdir()?;
    let settings = Settings {
        rounds_per_day,
        ..settings(home.path())
    };
    let (stage, heard) = Stage::new(repo, home.path(), is_down);
    let asker = Origin {
        project: repo.project(),
        run: u64::MAX >> 1,
        attempt: 1,
    };
    let pace = Pace::acquire_in(home.path(), None)?;
    let killed = pace.send("any", Some(&asker))?;
    assert!(killed.is_ok(), "held back");
    let begun = "SELECT json_array(id, record -> '$.stages[0].started_ms') FROM trace LIMIT 1";
    for (run, attempt) in repo.read(begun, [])? {
        let dead = Origin {
            run,
            attempt,
            ..asker.clone()
        };
        let paid = pace.send("any", Some(&dead))?.ok().context("held back")?;
        pace.settle(&paid, &Charge::Answered(1))?;
        assert_eq!(untold(home.path())?, [paid.id]);
    }
    let _lease = repo.lease()?;
    let seen = Loop {
        repo,
        home: home.path(),
        switches: &stage.upstream.switches,
        heard,
    };
    std::thread::scope(|scope| {
        let service = scope.spawn(|| symbiote_service::run(repo, &settings, &stage));
        let acted = act(&seen);
        drop(seen);
        let ended = service.join();
        ended.map_err(|_| anyhow::anyhow!("the loop panicked"))??;
        acted
    })?;
    assert_eq!(symbiote_service::status(repo)?["event"], "stopped");
    let sql = "SELECT json_quote(id) FROM request WHERE charge IS NULL AND next_ms IS NULL";
    let running: Vec<u64> = store(home.path()).read(sql, ())?;
    assert!(
        running.is_empty(),
        "a killed request still counts as running"
    );
    let left = untold(home.path())?;
    assert!(left.is_empty(), "no record tells of a charge: {left:?}");
    assert_eq!(sockets(home.path())?.next(), None, "left its socket behind");
    Ok(())
}

fn untold(home: &Path) -> Result<Vec<u64>> {
    let sql = "SELECT json_quote(id) FROM request WHERE charge IS NOT NULL AND NOT entered";
    store(home).read(sql, ())
}

fn sockets(home: &Path) -> Result<impl Iterator<Item = PathBuf> + use<>> {
    let paths = fs::read_dir(home)?.filter_map(|entry| Some(entry.ok()?.path()));
    Ok(paths.filter(|path| path.extension().is_some_and(|end| end == "sock")))
}

fn woken() -> Result<()> {
    let home = tempdir()?;
    let bind = |name: &str| -> Result<UnixDatagram> {
        let socket = UnixDatagram::bind(home.path().join(name))?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    };
    let sockets = [bind("notice-1.sock")?, bind("other.sock")?];
    notify_all(home.path())?;
    let told = sockets.map(|socket| socket.recv(&mut [0; 8]).is_ok());
    assert_eq!(told, [true, false], "woke the wrong programs");
    Ok(())
}

fn single(case: Sample) -> Result<()> {
    let (dir, home) = (tempdir()?, tempdir()?);
    let repo = Arc::new(init(dir.path(), case)?);
    let settings = Settings {
        once: true,
        auto_land: true,
        ..settings(home.path())
    };
    let base = repo.base()?.head;
    let (stage, heard) = Stage::new(&repo, home.path(), true);
    let refused = symbiote_service::run(&repo, &settings, &stage);
    let refused = refused.expect_err("worked without a sandbox");
    assert!(refused.is::<Unavailable>(), "{refused:#}");
    assert_eq!(repo.base()?.head, base);
    stage
        .upstream
        .switches
        .is_down
        .store(false, Ordering::Relaxed);
    symbiote_service::run(&repo, &settings, &stage)?;
    drop(stage);
    let told: Vec<Value> = heard.iter().collect();
    let landed = told.iter().filter(|told| told["event"] == "landed");
    let landed: Vec<_> = landed.map(|told| told["run"]["outcome"].clone()).collect();
    assert_eq!(landed, ["landed"], "{told:?}");
    assert_ne!(repo.base()?.head, base);
    assert_eq!(repo.state()?.sequence, 1);
    attached(&repo, true, 2, |seen| {
        seen.until("sandbox_unavailable")?;
        let left = untold(seen.home)?;
        assert!(left.is_empty(), "forgot what a dead round cost: {left:?}");
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("complete")?["wait_secs"], DAY_SECS);
        assert_eq!(repo.state()?.sequence, 2);
        Ok(())
    })
}

fn unattended(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    attached(&repo, true, 1, |seen| {
        for secs in [1, 2, 4] {
            let told = seen.until("sandbox_unavailable")?;
            assert_eq!(told["wait_secs"], secs, "asked again without a pause");
        }
        assert_eq!(repo.state()?.sequence, 0);
        seen.switches.is_spent.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("provider_budget")?["wait_secs"], DAY_SECS);
        assert_eq!(repo.state()?.sequence, 0, "worked without an allowance");
        seen.switches.is_spent.store(false, Ordering::Relaxed);
        seen.switches.is_mute.store(true, Ordering::Relaxed);
        seen.wake()?;
        let wait_secs = seen.until("daily_limit")?["wait_secs"].as_u64();
        assert!(matches!(wait_secs, Some(30..=60)), "{wait_secs:?}");
        let state = repo.state()?;
        assert_eq!((state.sequence, state.budget.rounds), (1, 1));
        assert!(state.waiting.contains(1), "lost a finished fix");
        assert_eq!(state.asks.len(), 1, "forgot what it did not ask");
        seen.change(|state| state.asks[0].after_ms = 0)?;
        assert!(seen.rests()?);
        let state = repo.state()?;
        assert!(state.asks.is_empty(), "never asked again");
        assert_eq!((state.sequence, state.budget.rounds), (1, 1));
        let others = 2..=12;
        add(&repo, "other.py", case.source)?;
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        seen.change(|state| {
            state.sequence = *others.end();
            others.clone().for_each(|id| state.waiting.offer(id));
            state.budget.day -= 1;
        })?;
        assert_eq!(seen.until("complete")?["wait_secs"], DAY_SECS);
        let last = repo.state()?.sequence;
        assert_eq!(last, *others.end() + 1, "no round on a new day");
        seen.change(|state| others.clone().for_each(|id| state.waiting.settle(id)))?;
        Ok(())
    })
}

fn add(repo: &Repo, name: &str, source: &str) -> Result<()> {
    repo.git(&["reset", "-q", "--hard"])?;
    fs::write(repo.root.join(name), source)?;
    repo.git(&["add", name])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", name])?;
    Ok(())
}

fn muddled(case: Sample) -> Result<()> {
    for rounds in [1, 2] {
        let dir = tempdir()?;
        let repo = Arc::new(init(dir.path(), case)?);
        add(&repo, "other.py", case.source)?;
        attached(&repo, true, rounds, |seen| {
            seen.until("sandbox_unavailable")?;
            let is_alone = rounds == 1;
            let is_fruitless = &seen.switches.is_fruitless;
            is_fruitless.store(!is_alone, Ordering::Relaxed);
            seen.switches.is_muddled.store(true, Ordering::Relaxed);
            seen.switches.is_down.store(false, Ordering::Relaxed);
            seen.wake()?;
            if is_alone {
                seen.until("controller_error")?;
            } else {
                let told = seen.until("complete")?;
                assert_eq!(told["wait_secs"], 0, "left a broken round for later");
            }
            assert!(seen.rests()?);
            let state = repo.state()?;
            assert_eq!(state.sequence, u64::from(rounds));
            assert_eq!(state.waiting.len(), 1);
            assert!(repo.working()?.is_empty(), "a broken round keeps its file");
            assert!(repo.unfinished()?.is_empty(), "forgot a broken round");
            Ok(())
        })?;
    }
    Ok(())
}

fn handed_in(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    add(&repo, "other.py", case.source)?;
    attached(&repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let is_first = seen.until("reserved")?["path"] == case.path;
        assert_eq!(seen.until("budget")?["rounds"], 1);
        let path = [case.path, "other.py"][usize::from(is_first)];
        let told = repo.report_bug("a limit is not kept", Some(path), None)?;
        seen.change(|state| state.budget.day -= 1)?;
        assert_eq!(seen.until("reserved")?["path"], ".", "no search first");
        let working: Vec<_> = repo.working()?.iter().map(|run| run.id).collect();
        assert_eq!(working.first(), Some(&1), "waited for the long hunt");
        seen.switches.is_held.store(false, Ordering::Relaxed);
        seen.until("ready")?;
        assert_eq!(repo.inspect(2, false)?["run"]["row"], told["id"]);
        Ok(())
    })
}

fn signs_in(seen: &Loop<'_>) -> Result<()> {
    assert_eq!(seen.until("github_attention")?["wait_secs"], 1);
    seen.until("working")?;
    assert_eq!(seen.logins(), 1, "asked again with a refused sign-in");
    seen.until("ready")?;
    seen.wake()?;
    seen.until("github_attention")?;
    let asked = Instant::now();
    seen.until("github_attention")?;
    let waited_secs = asked.elapsed().as_secs();
    assert!(
        waited_secs >= DELIVERY_WAIT_SECS / 2,
        "asked without a pause"
    );
    assert_eq!(seen.logins(), 2, "asked again with a refused sign-in");
    seen.switches.is_down.store(true, Ordering::Relaxed);
    seen.switches.is_reachable.store(true, Ordering::Relaxed);
    seen.switches.revision.store(1, Ordering::Relaxed);
    seen.until("github_login_pending")?;
    assert_eq!(seen.logins(), 4, "went on with a lost connection");
    Ok(())
}

fn delivered(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let origin = init(dir.path(), case)?;
    origin.git(&["config", "receive.denyCurrentBranch", "ignore"])?;
    let url = format!("file://{}", origin.root.display());
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = Arc::new(connected.repo);
    crate::delivery::preflight(&repo)?;
    repo.git(&["config", "user.name", "Host"])?;
    repo.git(&["config", "user.email", "host@localhost"])?;
    attached(&repo, false, 1, |seen| {
        signs_in(seen)?;
        assert!(!seen.rests()?, "forgot a finished fix");
        add(&origin, "other.py", case.source)?;
        seen.switches.is_reachable.store(true, Ordering::Relaxed);
        for _ in 0..rebase::SETTLE_STEPS_MAX {
            seen.wake()?;
            if seen.rests()? {
                break;
            }
        }
        let run = repo.inspect(1, false)?;
        assert_eq!(run["outcome"], "landed", "{}", run["prior_attempts"]);
        assert_ne!(run["prior_attempts"], Value::Null, "moved without a check");
        assert_eq!(repo.base()?.head, origin.base()?.head);
        assert_eq!(origin.git(&["rev-list", "--count", "main"])?, "3");
        let fixed = origin.git(&["show", &format!("main:{}", case.path)])?;
        assert!(fixed.contains(case.after));
        let begun = repo.state()?.sequence;
        seen.switches.is_red.store(true, Ordering::Relaxed);
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        seen.change(|state| {
            state.suspended = Some(1);
            state.budget.day -= 1;
        })?;
        assert_eq!(seen.until("complete")?["wait_secs"], RESUME_SECS);
        let state = repo.state()?;
        assert_eq!(state.sequence, begun + 1, "a red main stopped the hunt");
        assert_eq!(state.suspended, Some(1));
        seen.switches.is_red.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("delivery_resumed")?["id"], 1);
        assert!(seen.rests()?);
        seen.switches.is_down.store(true, Ordering::Relaxed);
        add(&origin, "more.py", case.source)?;
        seen.nudge()?;
        assert_eq!(seen.until("github_attention")?["wait_secs"], 1);
        assert!(seen.rests()?);
        assert_ne!(repo.base()?.head, origin.base()?.head, "asked a lost host");
        let logins = seen.logins();
        seen.switches.is_reachable.store(true, Ordering::Relaxed);
        assert!(seen.rests()?, "slept through a login");
        assert_eq!(repo.base()?.head, origin.base()?.head, "left behind main");
        assert_eq!(seen.logins(), logins, "dropped a pending login");
        Ok(())
    })
}
