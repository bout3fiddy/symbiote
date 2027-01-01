use super::intent::controller;
use super::rebase::stacked;
use super::*;
use crate::pace::{Offer, fill};
use std::collections::BTreeSet;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};
use symbiote_core::accept::{Gate, Merge};
use symbiote_core::request::Charge;
use symbiote_core::schedule::DELIVERY_WAIT_SECS;
use symbiote_engine::acceptance::{Bundle, Paused, Policy, Remote, SignIn};
use symbiote_engine::advisory::AdvisorySource;
use symbiote_engine::{Connection, LEASE_WAIT, Lease, Origin, Sheet};
use symbiote_providers::budget::{Pace, store};
use symbiote_providers::machine::{self, Machine};
use symbiote_providers::sandbox::Unavailable;
use symbiote_service::{DAY_SECS, Host, Settings, notify, notify_all};

const EVENTS_MAX: usize = 512;
const LATE_CALLS_MAX: usize = 5;
const PATIENCE: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(10);
const POLLS_MAX: usize = 30_000;
pub(super) const WAITS: &str = "cat > /dev/null; touch begun
for _ in $(seq 60000); do
    [ -e go ] && exec echo verified; sleep 0.01
done
";
const WAITS_DIGEST: &str = "7e49f8d621906064101529f58f6e5db7ca2715907b9b2137f72c9c648f466656";
const ANSWERS: u64 = 4;
pub(super) const BAD: &str = "0 + ";
pub(super) const RIVAL: &str = "refs/rival";
static ROOM: idle::Room = idle::Room::new();
static WIDE_LIMIT: AtomicU64 = AtomicU64::new(12_800 * 1024 * 1024);
static WIDE_ROOM: WideRoom = WideRoom;

struct WideRoom;

impl Machine for WideRoom {
    fn check_home(&self) -> Result<PathBuf> {
        Ok(std::env::temp_dir().join(format!("check-wide-{}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        let bytes = WIDE_LIMIT.load(Ordering::SeqCst);
        assert!(bytes > 0);
        (bytes, bytes)
    }

    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        ROOM.call(args, input, kept, secs)
    }
}

type Stop = (&'static AtomicBool, fn() -> bool);

macro_rules! stop {
    () => {{
        static FLAG: AtomicBool = AtomicBool::new(false);
        FLAG.store(false, Ordering::Relaxed);
        (&FLAG, || FLAG.load(Ordering::Relaxed))
    }};
}

type Activity = (&'static str, fn(Sample) -> Result<()>);

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Python);
    woken().context("a notice")?;
    supervised().context("a failed reload")?;
    renewed().context("an interrupted sign-in")?;
    unattended(case).context("rounds without a code host")?;
    let activities: [Activity; 19] = [
        ("rounds with a code host", delivered),
        ("a long project check beside other work", checked_beside),
        (
            "switch during a request, a verification and a merge",
            switched,
        ),
        ("a loop that begins while another ends", followed),
        ("a full disk between steps", disk_wait),
        ("a hunt beside a proof at the model limit", beside_proof),
        ("steps without an allowance", out_of_money),
        ("a round that breaks off", muddled),
        ("a look while a delivery waits", restarted),
        ("a single round", single),
        ("the idle command beside the loop", beside),
        ("a round that breaks off beside a long hunt", broken_beside),
        ("a loop that dies while it ends", abandoned),
        ("a loop that inherits a full machine", inherited),
        ("a bug handed in during a long hunt", handed_in),
        ("a loop whose worker panics", panicked),
        ("a jar with two places left", crowded),
        ("a proof with every model place taken", full_models),
        ("two rechecks with every model place taken", full_rechecks),
    ];
    let flags: [[Stop; 2]; ANSWERS as usize] = [
        [stop!(), stop!()],
        [stop!(), stop!()],
        [stop!(), stop!()],
        [stop!(), stop!()],
    ];
    let names: BTreeSet<_> = activities.iter().map(|(name, _)| *name).collect();
    assert_eq!(names.len(), activities.len());
    assert!(names.iter().all(|name| !name.is_empty()));
    let cases = Vec::from_iter(0..flags.len() + activities.len());
    crate::abreast::independent(&cases, |&i| {
        if let Some(&stops) = flags.get(i) {
            let answer = i as u64 + 1;
            return passed_on(answer, stops)
                .with_context(|| format!("a shared push handed over at {answer}"));
        }
        let (name, act) = activities[i - flags.len()];
        act(case).context(name)
    })
    .map(drop)
}

#[derive(Default)]
struct Switches {
    is_down: AtomicBool,
    fill_disk: AtomicBool,
    waits: AtomicU64,
    is_lost: AtomicBool,
    unreadable: AtomicBool,
    is_quiet: AtomicBool,
    needs_review: AtomicBool,
    is_spent: AtomicBool,
    is_reachable: AtomicBool,
    logins: AtomicU64,
    revision: AtomicU64,
    is_muddled: AtomicBool,
    is_fruitless: AtomicBool,
    is_held: AtomicBool,
    holds_proof: AtomicBool,
    holds_verify: AtomicBool,
    holds_merge: AtomicBool,
    merges: AtomicU64,
    three: AtomicBool,
    is_asked_on: AtomicBool,
    is_costly: AtomicBool,
    is_broken: AtomicBool,
    answers: AtomicU64,
    ends_after: AtomicU64,
}

struct Stage<const WIDE: bool = false> {
    home: PathBuf,
    case: Sample,
    upstream: Upstream,
    told: SyncSender<Value>,
    lease: Option<Lease>,
}

impl<const WIDE: bool> Stage<WIDE> {
    fn new(repo: &Arc<Repo>, home: &Path, is_down: bool) -> (Self, Receiver<Value>) {
        let (told, heard) = sync_channel(EVENTS_MAX);
        let switches = Arc::new(Switches::default());
        switches.is_down.store(is_down, Ordering::Relaxed);
        let upstream = Upstream {
            repo: repo.clone(),
            stop: None,
            switches,
        };
        let stage = Self {
            home: home.to_owned(),
            case: sample(Runtime::Python),
            upstream,
            told,
            lease: None,
        };
        (stage, heard)
    }
}

impl<const WIDE: bool> Host for Stage<WIDE> {
    type Access = Door;
    const MACHINE: &'static dyn Machine = if WIDE { &WIDE_ROOM } else { &ROOM };
    const LOOK_SECS: u64 = 1;
    const PILE_CLOCK: fn() -> Result<u64> = super::later;

    fn access(&self) -> Door {
        Door(self.upstream.clone(), None)
    }

    fn pace(&self) -> Result<Pace> {
        let switches = &self.upstream.switches;
        if copies::FULL.get() {
            copies::FULL.set(switches.fill_disk.load(Ordering::Relaxed));
            switches.waits.fetch_add(1, Ordering::Relaxed);
        }
        let offer = if switches.is_down.load(Ordering::Relaxed) {
            Offer::Blocked
        } else if switches.is_spent.load(Ordering::Relaxed) {
            Offer::Delayed
        } else if switches.three.load(Ordering::Relaxed) {
            Offer::Three
        } else {
            Offer::Free
        };
        Pace::acquire_in(&self.home, Some(Box::new(offer)))
    }

    fn workers<'a>(&self, pace: &'a Pace) -> Result<impl Workers + 'a> {
        let team = Team {
            model: resume::AnyStage(self.case, "supported"),
            sandbox: Checks(self.case),
        };
        let switches = self.upstream.switches.clone();
        Ok(Shift(team, switches, self.home.clone(), pace))
    }

    fn settle_due(&self, due: Vec<symbiote_core::request::Sent>) -> Result<bool> {
        let pace = Pace::acquire_in(&self.home, None)?;
        let mut paid = false;
        for sent in due {
            let rows = [symbiote_core::request::Listed {
                id: sent.model.clone(),
                start_ms: sent.at_ms,
                end_ms: sent.at_ms,
                nano_usd: 0,
            }];
            let late = sent.model == "late"
                && self.upstream.switches.waits.fetch_add(1, Ordering::Relaxed) > 0;
            paid |= pace.claim(&sent, late.then_some(&rows[..]))?.is_some();
        }
        Ok(paid)
    }

    fn tidy(&self, project: &str) -> Result<()> {
        machine::tidy(&ASIDE, project, None)?;
        machine::tidy(&FOLDERS, project, None)
    }

    fn advisories(&self) -> impl AdvisorySource + Send + 'static {
        advisory::Feed::Silent
    }

    fn show(&self, event: Event) {
        if matches!(event, Event::Dispatch { .. }) {
            if self.upstream.switches.three.load(Ordering::Relaxed) {
                let active = self.upstream.repo.active_steps().expect("active steps");
                let checks = active.iter().filter(|(_, job)| job.is_check()).count();
                let turns = symbiote_engine::check_turns().expect("check turns");
                assert!(checks <= turns, "too many checks: {active:?}");
                assert!(active.len() - checks <= 3, "too many steps: {active:?}");
                if WIDE && checks >= 3 {
                    WIDE_LIMIT.store(4_608 * 1024 * 1024, Ordering::SeqCst);
                }
            }
            copies::FULL.set(self.upstream.switches.fill_disk.load(Ordering::Relaxed));
        }
        self.report(json!(event));
    }

    fn report(&self, value: Value) {
        if value["event"] == "flow" && value["picked"] == true && value["pool"] == 1 {
            let active = |slot: usize| value["flows"][slot][1].as_u64().expect("active checks");
            let rechecks = value["rechecks"].as_u64().expect("active rechecks");
            let servers = value["servers"][1].as_u64().expect("check slots");
            assert!(active(1) + active(4) + rechecks < servers, "{value}");
        }
        let sent = self.told.try_send(value);
        let is_full = matches!(sent, Err(TrySendError::Full(_)));
        assert!(!is_full, "the loop talks without end");
    }

    fn leave(&self) -> Result<()> {
        self.lease.iter().try_for_each(Lease::end)
    }
}

struct Shift<'a, W>(W, Arc<Switches>, PathBuf, &'a Pace);

impl<W: Workers> Workers for Shift<'_, W> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let Self(team, switches, home, pace) = self;
        assert!(
            !switches.is_broken.load(Ordering::Relaxed),
            "a worker broke"
        );
        let sent = if step.action().is_some_and(|action| !action.is_free()) {
            Some(
                pace.send("any", sheet.origin.as_ref())?
                    .ok()
                    .context("held back")?,
            )
        } else {
            None
        };
        let held = match step {
            Step::Verify(_) => Some(&switches.holds_verify),
            Step::Prove(_) => Some(&switches.holds_proof),
            Step::Hunt => Some(&switches.is_held),
            _ => None,
        };
        if let Some(held) = held.filter(|held| held.load(Ordering::Relaxed)) {
            let is_free = |_| {
                std::thread::sleep(POLL);
                !held.load(Ordering::Relaxed)
            };
            ensure!((0..POLLS_MAX).any(is_free), "held too long");
        }
        if let Some(sent) = sent {
            pace.settle(&sent, &Charge::Answered(1))?;
        }
        if switches.is_costly.load(Ordering::Relaxed) {
            fill(home, 0.0)?;
        }
        if matches!(step, Step::Read | Step::Derive | Step::Find)
            && switches.is_fruitless.load(Ordering::Relaxed)
        {
            let basis = plan.basis.as_ref().context("missing request")?;
            return Ok(Reply::Rows(vec![(basis.rows[0].id, vec![])]));
        }
        if matches!(step, Step::Hunt) && switches.is_fruitless.swap(false, Ordering::Relaxed) {
            return Ok(Reply::Hunt(None));
        }
        if switches.is_muddled.swap(false, Ordering::Relaxed) {
            return Ok(Reply::Judge(true));
        }
        if matches!(step, Step::Baseline) {
            return Ok(Reply::Baseline);
        }
        let is_over = *step == Step::Hunt && !switches.is_asked_on.load(Ordering::Relaxed);
        let reply = team.execute(step, plan, snapshot, sheet)?;
        if is_over {
            sheet.over.push("hunt".into());
        }
        Ok(reply)
    }
}

struct Door(Upstream, Option<Instant>);

impl SignIn for Door {
    type Remote = Upstream;

    fn open(&mut self) -> Result<Upstream> {
        let switches = &self.0.switches;
        switches.logins.fetch_add(1, Ordering::Relaxed);
        let revision = switches.revision.load(Ordering::Relaxed);
        ensure!(revision > 0, "GitHub login expired");
        if let Some(retry) = self.1 {
            assert!(Instant::now() >= retry, "retried sign-in early");
        } else if switches.needs_review.load(Ordering::Relaxed) {
            let retry = Instant::now() + Duration::from_secs(1);
            self.1 = Some(retry);
            return Err(symbiote_providers::github::RetryAt(retry).into());
        }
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
pub(super) struct Upstream {
    stop: Option<&'static AtomicBool>,
    repo: Arc<Repo>,
    switches: Arc<Switches>,
}

impl Upstream {
    pub(super) fn new(repo: &Repo) -> Self {
        Self {
            repo: Arc::new(repo.clone()),
            stop: None,
            switches: Arc::default(),
        }
    }

    fn answered(&self) -> Result<()> {
        let nr = self.switches.answers.fetch_add(1, Ordering::Relaxed) + 1;
        if nr == self.switches.ends_after.load(Ordering::Relaxed) {
            self.stop
                .context("missing service")?
                .store(true, Ordering::Relaxed);
            bail!("GitHub transport failed");
        }
        Ok(())
    }

    fn tip(&self, branch: &str) -> Result<Option<String>> {
        let name = format!("refs/heads/{branch}");
        let found = self.repo.git(&["ls-remote", "origin", &name])?;
        Ok(found.split_whitespace().next().map(str::to_owned))
    }

    fn push(&self, head: &str, branch: &str) -> Result<()> {
        let refs = format!("+{head}:refs/heads/{branch}");
        self.repo.git(&["push", "-q", "origin", &refs])?;
        Ok(())
    }
}

impl Remote for Upstream {
    fn current(&mut self, policy: &Policy) -> Result<String> {
        if self.switches.is_lost.swap(false, Ordering::Relaxed) {
            self.switches.is_reachable.store(false, Ordering::Relaxed);
            bail!("GitHub transport failed");
        }
        ensure!(!self.switches.is_quiet.load(Ordering::Relaxed), Paused);
        self.tip(&policy.branch)?.context("missing main")
    }
    fn stage(&mut self, _: &Policy, bundle: &Bundle, parent: &str) -> Result<String> {
        let nr = symbiote_engine::now_ms()?.to_string();
        let commit = ["commit-tree", &bundle.tree, "-p", parent, "-m", &nr];
        self.repo.git(&commit)
    }
    fn publish(&mut self, _: &Policy, branch: &str, head: &str) -> Result<()> {
        self.push(head, branch)?;
        self.answered()
    }
    fn branch(&mut self, _: &Policy, branch: &str) -> Result<Option<String>> {
        self.tip(branch)
    }
    fn checks(&mut self, _: &Policy, branch: &str, head: &str) -> Result<Gate> {
        self.answered()?;
        ensure!(
            !self.switches.unreadable.load(Ordering::Relaxed),
            "checks offline"
        );
        if self.tip(branch)?.as_deref() != Some(head) {
            return Ok(Gate::Missing);
        }
        let is_bad = self.repo.git(&["grep", "-q", BAD, head]).is_ok();
        Ok(if is_bad { Gate::Failed } else { Gate::Passed })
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
        ensure!(
            !self.switches.needs_review.load(Ordering::Relaxed),
            symbiote_providers::github::BranchRule
        );
        if let Ok(rival) = self.repo.git(&["rev-parse", "-q", "--verify", RIVAL]) {
            self.push(&rival, &policy.branch)?;
            self.repo.git(&["update-ref", "-d", RIVAL])?;
        }
        self.switches.merges.fetch_add(1, Ordering::Relaxed);
        idle::until("permission to merge", || {
            !self.switches.holds_merge.load(Ordering::Relaxed)
        })?;
        if self.push(head, &policy.branch).is_err() {
            return Ok(Merge::Refused);
        }
        self.answered()?;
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
    stop: &'static AtomicBool,
}

impl Loop<'_> {
    fn until(&self, event: &str) -> Result<Value> {
        self.wait_for(event, |told| Ok(told["event"] == event))
    }

    fn wait_for(&self, event: &str, mut done: impl FnMut(&Value) -> Result<bool>) -> Result<Value> {
        let deadline = Instant::now() + PATIENCE;
        for _ in 0..EVENTS_MAX {
            let left = deadline.saturating_duration_since(Instant::now());
            let told = self.heard.recv_timeout(left);
            let told = told.with_context(|| format!("never heard of {event}"))?;
            if done(&told)? {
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

    fn steps(&self) -> Result<Vec<Value>> {
        let mut steps = vec![];
        for _ in 0..EVENTS_MAX {
            let told = self.heard.recv_timeout(PATIENCE)?;
            assert_ne!(told["event"], "daily_limit", "rested for hunts beside work");
            if told["event"] == "dispatch" {
                steps.push(told["action"].clone());
            } else if told["event"] == "provider_budget" {
                let secs = told["wait_secs"].as_u64().context("missing wait")?;
                assert!((1..=600).contains(&secs), "waits {secs} s");
                return Ok(steps);
            }
        }
        bail!("talked without end")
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
}

impl Drop for Loop<'_> {
    fn drop(&mut self) {
        self.switches.holds_merge.store(false, Ordering::Relaxed);
        self.switches.holds_proof.store(false, Ordering::Relaxed);
        self.switches.holds_verify.store(false, Ordering::Relaxed);
        self.switches.is_held.store(false, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
        let _ = notify_all(self.home);
    }
}

fn settings(home: &Path) -> Settings {
    Settings {
        home: home.to_owned(),
        runtime: None,
        hunts_per_day: 1,
        usd_per_day: None,
        interval_secs: DAY_SECS,
        once: false,
        auto_land: false,
        stop: || false,
    }
}

fn attached(
    stop: Stop,
    repo: &Arc<Repo>,
    is_down: bool,
    hunts_per_day: u32,
    act: impl FnOnce(&Loop<'_>) -> Result<()>,
) -> Result<()> {
    attached_with::<false>(stop, repo, is_down, hunts_per_day, false, act)
}

fn attached_with<const WIDE: bool>(
    (flag, stop): Stop,
    repo: &Arc<Repo>,
    is_down: bool,
    hunts_per_day: u32,
    auto_land: bool,
    act: impl FnOnce(&Loop<'_>) -> Result<()>,
) -> Result<()> {
    let home = tempdir()?;
    let settings = Settings {
        auto_land,
        hunts_per_day,
        stop,
        ..settings(home.path())
    };
    let (mut stage, heard) = Stage::<WIDE>::new(repo, home.path(), is_down);
    stage.upstream.stop = Some(flag);
    let asker = Origin {
        project: repo.project(),
        run: u64::MAX >> 1,
        attempt: 1,
        step: "any".into(),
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
    stage.lease = Some(repo.lease(Duration::ZERO)?);
    let seen = Loop {
        repo,
        home: home.path(),
        switches: &stage.upstream.switches,
        heard,
        stop: flag,
    };
    serve(&stage, &settings, seen, act)?;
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

fn serve<const WIDE: bool>(
    stage: &Stage<WIDE>,
    settings: &Settings,
    seen: Loop<'_>,
    act: impl FnOnce(&Loop<'_>) -> Result<()>,
) -> Result<()> {
    let repo = seen.repo;
    std::thread::scope(|scope| {
        let service = scope.spawn(|| symbiote_service::run(repo, settings, stage));
        let acted = act(&seen);
        drop(seen);
        let ended = service.join();
        ended.map_err(|_| anyhow::anyhow!("the loop panicked"))??;
        acted
    })
}

fn untold(home: &Path) -> Result<Vec<u64>> {
    let sql = "SELECT json_quote(id) FROM request WHERE charge IS NOT NULL AND NOT entered";
    store(home).read(sql, ())
}

fn sockets(home: &Path) -> Result<impl Iterator<Item = PathBuf> + use<>> {
    let paths = fs::read_dir(home)?.filter_map(|entry| Some(entry.ok()?.path()));
    Ok(paths.filter(|path| path.extension().is_some_and(|end| end == "sock")))
}

fn renewed() -> Result<()> {
    use symbiote_providers::github::{Mode, RetryAt, connect_in, store_load, store_save};
    use ureq::{Agent, Body, SendBody, http::Request, http::Response, middleware::MiddlewareNext};
    let home = tempdir()?;
    let vault = home.path().join("github-session.json");
    let issued = symbiote_engine::now_ms()? / 1000 - 3600;
    let grant = json!({"access_token":"ghu_old","refresh_token":"ghr_old",
        "expires_in":3600,"refresh_token_expires_in":86400,"token_type":"bearer"});
    let old = serde_json::to_vec(&json!({"Active":{"issued":issued,"grant":grant}}))?;
    store_save(&vault, &old)?;
    for rotate in [false, true] {
        let mut next = grant.clone();
        next["refresh_token"] = json!("ghr_next");
        let respond = move |req: Request<SendBody<'_>>, _: MiddlewareNext<'_>| {
            if !rotate || req.method() != "POST" {
                return Err(ureq::Error::StatusCode(503));
            }
            Ok(Response::new(Body::builder().data(next.to_string())))
        };
        let agent = Agent::config_builder().middleware(respond).build();
        let result = connect_in(
            home.path(),
            agent.into(),
            Mode::Status,
            |_, _| unreachable!(),
        );
        let error = result.err().context("unexpected sign-in")?;
        assert!(error.is::<RetryAt>(), "rotation {rotate}: {error:#}");
        let saved = store_load(&vault)?.context("lost grant")?;
        assert_eq!(saved == old, !rotate);
        let saved: Value = serde_json::from_slice(&saved)?;
        let expected = if rotate { "ghr_next" } else { "ghr_old" };
        assert_eq!(saved["Active"]["grant"]["refresh_token"], expected);
    }
    Ok(())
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

fn supervised() -> Result<()> {
    let home = tempdir()?;
    let script = r#"set -eu
cat > watch.py
project=$(printf project | sha256sum | cut -d' ' -f1)
export state=$HOME/.symbiote/repos/$project/.git/symbiote
mkdir -p "$state"
cat > project <<'SH'
if [ "$1" = --take-over ]; then
    echo '{"event":"stopped"}' > "$state/service.json"
    exit 1
fi
echo '{"event":"ready","pid":'$$'}' > "$state/service.json"
echo $$ >> starts
exec sleep 30 >/dev/null
SH
ln -s /bin/sh serve
python3 -I watch.py ./serve project &
parent=$!
trap 'kill "$parent" 2>/dev/null || true' EXIT
for _ in $(seq 250); do [ -s starts ] && break; sleep 0.02; done
old=$(cat starts)
unlink serve
if python3 -I watch.py; then exit 1; fi
kill -0 "$parent" "$old"
ln -s /bin/sh serve
if python3 -I watch.py; then exit 1; fi
for _ in $(seq 250); do [ "$(wc -l < starts)" -ge 2 ] && break; sleep 0.02; done
new=$(tail -1 starts)
kill -0 "$old" "$new"
kill "$parent"
wait "$parent"
trap - EXIT
cat starts
"#;
    let mut shell = Command::new("sh");
    shell.current_dir(home.path()).env_remove("SYMBIOTE_HOME");
    shell
        .env("HOME", home.path())
        .env("RUNTIME_DIRECTORY", home.path());
    let watch = include_bytes!("../../../../boat/watch.py");
    let output = process::run(shell.args(["-c", script]), watch.to_vec(), 128, 15)?;
    let starts = String::from_utf8(output)?;
    let pids: Vec<_> = starts.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);
    assert!(pids.into_iter().all(process::is_gone));
    Ok(())
}

fn held_call(lost: bool) -> Result<()> {
    let (dir, home) = (tempdir()?, tempdir()?);
    let home = home.path();
    let repo = Arc::new(init(dir.path(), sample(Runtime::Python))?);
    fs::write(
        home.join("budget.json"),
        r#"{"BOUNDLESS_API_KEY":{"usd_per_day":0.5}}"#,
    )?;
    let pace = Pace::acquire_in(home, None)?;
    let sent = pace.send("late", None)?.ok().context("held back")?;
    if lost {
        pace.ended(&sent)?;
        crate::pace::pass(home, symbiote_core::request::LISTED_MS)?;
    }
    let (stage, heard) = Stage::<false>::new(&repo, home, false);
    let (flag, stop) = stop!();
    let settings = Settings {
        stop,
        ..settings(home)
    };
    let seen = Loop {
        repo: &repo,
        home,
        switches: &stage.upstream.switches,
        heard,
        stop: flag,
    };
    serve(&stage, &settings, seen, |seen| {
        if !lost {
            let rest = seen.until("provider_budget")?;
            assert_eq!(repo.last_run()?, 0);
            assert!(
                rest["wait_secs"].as_u64().is_some_and(|secs| secs <= 5),
                "slept through a release"
            );
            pace.settle(&sent, &Charge::Refused)?;
        }
        seen.until("reserved")?;
        if lost {
            assert_eq!(seen.switches.waits.load(Ordering::Relaxed), 2);
            let sql = "SELECT json_quote(listed) FROM request WHERE id = ?1";
            assert_eq!(store(home).read::<String>(sql, [sent.id])?, ["late"]);
        }
        Ok(())
    })
}

fn local_keys() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let budget = r#"{"BOUNDLESS_API_KEY":{},"BOUNDLESS_API_KEY_B":{"requests_at_once":1}}"#;
    fs::write(home.join("budget.json"), budget)?;
    let local = |second| {
        Pace::acquire_for(home, Some(Box::new(Offer::Free)), |key| {
            key.ends_with("_B") == second
        })
    };
    let (first, second) = (local(false)?, local(true)?);
    assert_eq!(second.width(), 1);
    assert_eq!(second.live_width()?, 1);
    let sent = second.send("any", None)?.ok().context("held back")?;
    assert!(sent.key.ends_with("_B"));
    let both = Pace::acquire_in(home, None)?;
    let free = both
        .stay("any", None)?
        .ok()
        .context("waited on a busy key")?;
    assert_ne!(free.key, sent.key);
    both.settle(&free, &Charge::Answered(0))?;
    second.refused(&sent, symbiote_core::pace::Refusal::Other, 60)?;
    assert_eq!(second.live_width()?, 0);
    assert_eq!(local(true)?.width(), 0);
    assert_eq!(first.live_width()?, 2);
    let next = first.send("any", None)?.ok().context("held back")?;
    assert_ne!(next.key, sent.key);
    first.refused(&next, symbiote_core::pace::Refusal::Concurrency, 1)?;
    let both = Pace::at(home, first.now_ms()? + 60_000)?;
    let resume = |id| {
        both.reserve("any", None, Some(id), |_| true)?
            .ok()
            .context("held back")
    };
    let retry = resume(free.id)?;
    assert_eq!(retry.key, sent.key, "returned to the account that refused");
    both.settle(&retry, &Charge::Answered(2_750_000_000))?;
    let awake = resume(retry.id)?;
    assert_eq!(awake.key, free.key, "returned to a resting account");
    both.settle(&awake, &Charge::Answered(0))
}

fn last_call(critical: bool) -> Result<()> {
    let (dir, home) = (tempdir()?, tempdir()?);
    let home = home.path();
    let case = sample(Runtime::Python);
    let repo = Arc::new(init(dir.path(), case)?);
    let bug = report(
        &repo,
        "a limit is missed",
        Some(case.path),
        Some(case.probe.into()),
    )?;
    if critical {
        let sql =
            "UPDATE line SET body = json_set(body, '$.claim.severity', 'critical') WHERE id = ?1";
        assert_eq!(
            repo.write(sql, [bug["id"].as_u64().context("missing bug")?])?,
            1
        );
    }
    fs::write(
        home.join("budget.json"),
        r#"{"BOUNDLESS_API_KEY":{"usd_per_day":0.5}}"#,
    )?;
    let pace = Pace::acquire_in(home, None)?;
    let sent = pace.send("any", None)?.ok().context("held back")?;
    pace.settle(
        &sent,
        &Charge::Answered(symbiote_core::request::HOLD_NANO_USD),
    )?;
    let held = pace.send("any", None)?.ok().context("lost the last call")?;
    let waiting = Pace::acquire_in(home, Some(Box::new(Offer::Free)))?;
    assert!(!waiting.urgent_ready()?);
    assert!((1..=symbiote_core::request::LISTED_MS).contains(&waiting.wait_ms));
    pace.settle(&held, &Charge::Refused)?;
    let (stage, heard) = Stage::<false>::new(&repo, home, false);
    let settings = Settings {
        once: true,
        ..settings(home)
    };
    symbiote_service::run(&repo, &settings, &stage)?;
    let steps = heard
        .try_iter()
        .filter(|event| event["event"] == "dispatch");
    let actions = steps
        .map(|event| event["action"].clone())
        .collect::<Vec<_>>();
    if critical {
        assert_eq!(actions, ["prove", "judge"]);
    } else {
        assert_eq!(actions, ["prove"]);
    }
    Ok(())
}

pub(super) fn project_spending() -> Result<()> {
    last_call(false)?;
    last_call(true)?;
    local_keys()?;
    held_call(true)?;
    held_call(false)?;
    let dir = tempdir()?;
    let budget = r#"{"BOUNDLESS_API_KEY":{"usd_per_day":5.6,"requests_at_once":10}}"#;
    fs::write(dir.path().join("budget.json"), budget)?;
    let pace = Pace::acquire_in(dir.path(), None)?;
    assert_eq!(pace.project_width(10, 0.56), 1);
    assert_eq!(pace.project_width(10, 0.560000001), 2);
    for runtime in [Runtime::Python, Runtime::Go, Runtime::Rust] {
        daily_spending(sample(runtime)).with_context(|| format!("{runtime:?}"))?;
    }
    Ok(())
}

fn daily_spending(case: Sample) -> Result<()> {
    use symbiote_core::pace::{DAY_MS, HUNT_USD};
    use symbiote_providers::budget::spent_today;
    let (dir, home) = (tempdir()?, tempdir()?);
    let home = home.path();
    let repo = Arc::new(init(dir.path(), case)?);
    let origin = Origin {
        project: repo.project(),
        run: 99,
        attempt: 1,
        step: "find".into(),
    };
    let pace = Pace::acquire_in(home, None)?;
    let send = |from: &Origin| pace.send("any", Some(from))?.ok().context("held back");
    pace.settle(&send(&origin)?, &Charge::Refused)?;
    let open = send(&origin)?;
    let _other = send(&Origin {
        project: "elsewhere".into(),
        ..origin.clone()
    })?;
    for number in 1..=4 {
        repo.add_row(&Draft {
            parent: None,
            words: format!("Limit {number} holds"),
            body: Body::promise(String::new(), String::new()),
            added_by: "model".into(),
            run: None,
        })?;
    }
    let attach = |limit, last| spending_round(&repo, home, case, limit, last);
    let limit = Some(HUNT_USD + 1e-9);
    attach(limit, 1)?;
    assert_eq!(Some(spent_today(home, &repo.project())?), limit);
    attach(limit, 1)?;
    let wish = told::symbiote(&repo, &["add", "invariant", "A limit never increases"])?;
    attach(limit, 2)?;
    assert_eq!(repo.inspect(2, false)?["run"]["row"], wish["id"]);
    Pace::acquire_in(&repo.root.join(".git/home"), None)?;
    let other = told::symbiote(&repo, &["status"])?;
    assert_eq!(other["controller"]["usd_per_day"], json!(limit));
    assert!(other.get("usd_today").is_none());
    let interrupted =
        "UPDATE line SET outcome = 'interrupted' WHERE kind = 'behaviour' AND run = 1";
    assert_eq!(repo.write(interrupted, [])?, 1);
    let again = told::symbiote(&repo, &["add", "behaviour", "Limit 1 holds"])?;
    assert_eq!(again["id"], repo.inspect(1, false)?["run"]["row"]);
    attach(limit, 3)?;
    assert_eq!(repo.inspect(3, false)?["run"]["row"], again["id"]);
    attach(None, 4)?;
    crate::pace::pass(home, DAY_MS)?;
    assert_eq!(spent_today(home, &repo.project())?, HUNT_USD);
    pace.settle(&open, &Charge::Refused)?;
    attach(limit, 5)?;
    assert_eq!(spent_today(home, &repo.project())?, 1e-9);
    let from = Origin { run: 5, ..origin };
    let lost = send(&from)?;
    let late = send(&from)?;
    attach(limit, 5)?;
    let expire = "UPDATE request SET closes_ms = at_ms WHERE run = 5 AND charge IS NULL";
    assert_eq!(store(home).change(|db| Ok(db.execute(expire, [])?))?, 2);
    assert_eq!(spent_today(home, &repo.project())?, 0.500000001);
    attach(limit, 5)?;
    pace.settle(&late, &Charge::Answered(10_000_000))?;
    assert_eq!(spent_today(home, &repo.project())?, 0.260000001);
    attach(limit, 5)?;
    pace.settle(&lost, &Charge::Refused)?;
    attach(limit, 6)?;
    assert_eq!(spent_today(home, &repo.project())?, 0.010000002);
    Ok(())
}

fn spending_round(
    repo: &Arc<Repo>,
    home: &Path,
    case: Sample,
    usd_per_day: Option<f64>,
    last: u64,
) -> Result<()> {
    let settings = Settings {
        once: true,
        usd_per_day,
        ..settings(home)
    };
    let (mut stage, heard) = Stage::<false>::new(repo, home, false);
    stage.case = case;
    let switches = &stage.upstream.switches;
    switches.is_fruitless.store(true, Ordering::Relaxed);
    let before = repo.last_run()?;
    symbiote_service::run(repo, &settings, &stage)?;
    assert_eq!(repo.last_run()?, last);
    let event = if before == last {
        "daily_limit"
    } else {
        "complete"
    };
    let mark = heard.try_iter().find(|notice| notice["event"] == event);
    let mark = mark.context("wrong rest")?;
    if before == last {
        assert!(mark["wait_secs"].as_u64().is_some_and(|secs| secs <= 5));
    }
    assert_eq!(mark["usd_per_day"], json!(usd_per_day));
    assert_eq!(mark["places"], json!(symbiote_engine::places()?));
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
    let (stage, heard) = Stage::<false>::new(&repo, home.path(), true);
    let refused = symbiote_service::run(&repo, &settings, &stage);
    let refused = refused.expect_err("worked without a sandbox");
    assert!(refused.is::<Unavailable>(), "{refused:#}");
    assert_eq!(repo.base()?.head, base);
    let switches = &stage.upstream.switches;
    switches.is_down.store(false, Ordering::Relaxed);
    switches.is_asked_on.store(true, Ordering::Relaxed);
    pair::waiting(&repo, case)?;
    for (round, outcome) in [(2, Outcome::Written), (3, Outcome::Landed)] {
        symbiote_service::run(&repo, &settings, &stage)?;
        assert_eq!(repo.last_run()?, round);
        assert_eq!(repo.inspect(round, false)?["outcome"], json!(outcome));
    }
    drop(stage);
    let told: Vec<Value> = heard.iter().collect();
    let flows = told.iter().filter(|event| event["event"] == "flow");
    assert!(
        flows
            .clone()
            .any(|event| event["slot"] == 5 && event["pool"] == 0)
    );
    for flow in flows {
        let servers: [usize; 3] = serde_json::from_value(flow["servers"].clone())?;
        assert!(servers[0] > 0);
        assert_eq!(servers[1..], [1, 1]);
        let counts: [[usize; 2]; 7] = serde_json::from_value(flow["flows"].clone())?;
        assert_eq!(counts[0][0], 0);
        let late: [bool; 7] = serde_json::from_value(flow["late"].clone())?;
        assert!(!late[2] && !late[6]);
        assert_eq!(flow["held"], 0);
        assert_eq!(flow["rechecks"], 0);
        assert!(flow["at_ms"].as_u64().is_some_and(|at| at > 0));
    }
    let landed = told.iter().filter(|told| told["event"] == "landed");
    let landed: Vec<_> = landed.map(|told| told["run"]["outcome"].clone()).collect();
    assert_eq!(landed, ["landed"], "{told:?}");
    assert_ne!(repo.base()?.head, base);
    attached(stop!(), &repo, true, 2, |seen| {
        seen.until("sandbox_unavailable")?;
        let left = untold(seen.home)?;
        assert!(left.is_empty(), "forgot what a dead round cost: {left:?}");
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("complete")?["wait_secs"], DAY_SECS);
        assert_eq!(repo.last_run()?, 6);
        for id in [4, 5] {
            let derived = repo.inspect(id, false)?;
            assert_eq!(derived["stages"][0]["action"], "derive");
            assert_eq!(derived["outcome"], "no_finding");
        }
        let continued = repo.inspect(6, false)?;
        assert_eq!(continued["stages"][0]["action"], "baseline");
        assert_eq!(continued["stages"][1]["action"], "hunt");
        assert_eq!(continued["outcome"], "no_finding");
        Ok(())
    })
}

fn unattended(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    attached(stop!(), &repo, true, 1, |seen| {
        for secs in [1, 2, 4] {
            let told = seen.until("sandbox_unavailable")?;
            assert_eq!(told["wait_secs"], secs, "asked again without a pause");
        }
        assert_eq!(repo.last_run()?, 0);
        seen.switches.is_spent.store(true, Ordering::Relaxed);
        let own_prefix = "symbiote-4294967295-";
        let of_another = tempfile::Builder::new().prefix(own_prefix).tempdir()?;
        let live = format!("verify-{}", std::process::id());
        let kept = ["verify-main-4294967295", &live];
        for name in kept {
            fs::create_dir_all(ASIDE.project(name))?;
        }
        let old = left(seen.home)?;
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("provider_budget")?["wait_secs"], DAY_SECS);
        idle::until("old copies to go", || !old.iter().any(|path| path.exists()))?;
        assert!(of_another.path().exists(), "took what is not its own");
        assert_eq!(repo.last_run()?, 0, "worked without an allowance");
        seen.switches.is_spent.store(false, Ordering::Relaxed);
        assert!(repo.pause(true)?.is_empty());
        let old = left(seen.home)?;
        seen.wake()?;
        assert_eq!(seen.until("paused")?["wait_secs"], DAY_SECS);
        idle::until("old copies to go", || !old.iter().any(|path| path.exists()))?;
        assert_eq!(repo.last_run()?, 0, "worked in a pause");
        for name in kept {
            assert!(ASIDE.project(name).is_dir(), "removed {name}");
            ASIDE.call(&["drop", name], vec![], [0, 0], 60)?;
            assert!(!ASIDE.project(name).exists());
        }
        pair::submit(&repo, case)?;
        repo.pause(false)?;
        seen.wake()?;
        assert!(seen.rests()?);
        assert_eq!((repo.last_run()?, repo.hunts_today()?), (3, 1));
        assert_eq!(repo.approvals()?.len(), 1, "lost a finished fix");
        add(&repo, "other.py", case.source)?;
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        let others = "INSERT INTO line (kind, words, body, same, added_by, run)
            SELECT kind, words, body, json_array((SELECT count(*) FROM line), id), added_by, run
            FROM line WHERE kind = 'approval' LIMIT ?1";
        for count in [1, 2, 4, 4] {
            assert_eq!(repo.write(others, [count])?, count);
        }
        a_day_later(&repo)?;
        seen.wake()?;
        assert_eq!(seen.until("complete")?["wait_secs"], DAY_SECS);
        assert_eq!(repo.last_run()?, 4, "no round on a new day");
        Ok(())
    })
}

fn beside(case: Sample) -> Result<()> {
    let (dir, folder) = (tempdir()?, tempdir()?);
    let repo = Arc::new(init(dir.path(), case)?);
    idle::prepare(&repo)?;
    idle::says(folder.path(), "idle", "a sum", ("", "sh replay", 1))?;
    idle::says(folder.path(), "replay", "a sum", ("", "true", 1))?;
    idle::set(&repo, folder.path(), "sh idle")?;
    attached(stop!(), &repo, false, 1, |_| {
        idle::until("a find", || {
            idle::finds(&repo).is_ok_and(|finds| finds.len() == 1)
        })
    })
}

fn left(home: &Path) -> Result<[PathBuf; 4]> {
    let copy = ASIDE.project("temp-4294967295-0");
    let verify = ASIDE.project("verify-4294967295");
    let folders = ["temp", "repos"].map(|folder| home.join(folder));
    let [scratch, clone] = folders.map(|folder| folder.join("symbiote-4294967295-x"));
    let left = [copy, verify, scratch, clone];
    for folder in &left {
        fs::create_dir_all(folder)?;
    }
    Ok(left)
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
        pair::waiting(&repo, case)?;
        attached(stop!(), &repo, true, rounds, |seen| {
            seen.until("sandbox_unavailable")?;
            let is_fruitless = &seen.switches.is_fruitless;
            is_fruitless.store(rounds == 2, Ordering::Relaxed);
            seen.switches.is_muddled.store(true, Ordering::Relaxed);
            seen.switches.is_down.store(false, Ordering::Relaxed);
            seen.wake()?;
            let told = seen.until("ready")?;
            assert_eq!(told["wait_secs"], 0, "left a broken round for later");
            assert!(seen.rests()?);
            assert_eq!(repo.last_run()?, u64::from(rounds) + 2);
            assert_eq!(repo.approvals()?.len(), 1);
            assert!(repo.working()?.is_empty(), "a broken round keeps its file");
            assert!(repo.unfinished()?.is_empty(), "forgot a broken round");
            Ok(())
        })?;
    }
    Ok(())
}

fn broken_beside(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    add(&repo, "other.py", case.source)?;
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("dispatch")?["id"], 1);
        seen.switches.is_muddled.store(true, Ordering::Relaxed);
        let told = report(&repo, "a limit is not kept", Some(case.path), None)?;
        for _ in 0..2 {
            assert_eq!(seen.until("dispatch")?["id"], 2, "waited for the long hunt");
        }
        assert!(!seen.switches.is_muddled.load(Ordering::Relaxed));
        assert_eq!(repo.working()?.first().map(|run| run.id), Some(1));
        pair::submit(&repo, case)?;
        seen.switches.is_held.store(false, Ordering::Relaxed);
        seen.until("ready")?;
        let sql = "SELECT json_array(id, record ->> '$.started_ms', record ->> '$.finished_ms')
            FROM run WHERE record ->> '$.run.row' = ?1 ORDER BY id";
        let row = told["id"].as_u64().context("missing report")?;
        let tries = repo.read::<(u64, u64, Option<u64>)>(sql, [row])?;
        assert_eq!(tries[0].0, 2);
        for (nr, pair) in tries.windows(2).enumerate() {
            let end = pair[0].2.context("started the same work twice")?;
            let due = symbiote_core::line::due_again(nr as u32 + 1, end);
            assert!(due.is_some_and(|due| pair[1].1 >= due), "retried early");
        }
        Ok(())
    })
}

fn followed(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    add(&repo, "other.py", case.source)?;
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let is_first = seen.until("reserved")?["path"] == case.path;
        let path = [case.path, "other.py"][usize::from(is_first)];
        assert_eq!(seen.until("dispatch")?["id"], 1);
        assert!(repo.lease(Duration::ZERO).is_err(), "two owners");
        seen.stop.store(true, Ordering::Relaxed);
        seen.until("stopped")?;
        assert_eq!(repo.leaving()?, BTreeSet::from([1]));
        report(&repo, "a limit is not kept", Some(path), None)?;
        succeed(stop!(), &repo, seen, |next| {
            assert_eq!(next.until("dispatch")?["id"], 2, "waited for the last step");
            assert_eq!(next.until("finished")?["run"]["id"], 2);
            assert_eq!(repo.working()?.first().map(|run| run.id), Some(1));
            assert_eq!(repo.leaving()?, BTreeSet::from([1]));
            pair::submit(&repo, case)?;
            seen.switches.is_held.store(false, Ordering::Relaxed);
            next.until("ready")?;
            assert!(repo.leaving()?.is_empty());
            Ok(())
        })?;
        let stages = repo.inspect(1, false)?["stages"].take();
        let stages = stages.as_array().context("missing stages")?;
        let hunts = stages.iter().filter(|stage| stage["action"] == "hunt");
        let ends: Vec<_> = hunts.map(|stage| &stage["result"]).collect();
        assert_eq!(ends, ["found"], "began a step of the last loop anew");
        Ok(())
    })
}

fn succeed(
    (flag, stop): Stop,
    repo: &Arc<Repo>,
    last: &Loop<'_>,
    act: impl FnOnce(&Loop<'_>) -> Result<()>,
) -> Result<()> {
    let (mut stage, heard) = Stage::<false>::new(repo, last.home, false);
    let three = last.switches.three.load(Ordering::Relaxed);
    stage
        .upstream
        .switches
        .three
        .store(three, Ordering::Relaxed);
    stage.lease = Some(repo.lease(LEASE_WAIT)?);
    let settings = Settings {
        stop,
        ..settings(last.home)
    };
    let next = Loop {
        repo,
        home: last.home,
        switches: &stage.upstream.switches,
        heard,
        stop: flag,
    };
    serve(&stage, &settings, next, act)
}

fn passed_on(answer: u64, [first, second]: [Stop; 2]) -> Result<()> {
    let dir = tempdir()?;
    let (connected, ids) = stacked::queue(dir.path(), None)?;
    let repo = Arc::new(connected.repo);
    let origin = Repo::open(&dir.path().join("work"))?;
    add(&origin, "zone.ts", "export const zone = 1\n")?;
    origin.git(&["push", "-q", "../bare", "main"])?;
    repo.refresh()?;
    let deliver = |on: &Loop<'_>| {
        on.switches.is_reachable.store(true, Ordering::Relaxed);
        on.switches.revision.store(1, Ordering::Relaxed);
        notify_all(on.home)?;
        on.wait_for("delivery or stop", |told| {
            if told["pending"].is_object() || told["event"] == "github_attention" {
                notify_all(on.home)?;
            }
            Ok(told["event"] == "stopped" || told["delivery"].is_object())
        })
    };
    attached(first, &repo, true, repo.hunts_today()? + 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.switches.ends_after.store(answer, Ordering::Relaxed);
        seen.wake()?;
        let at_work = BTreeSet::from([seen.until("dispatch")?["id"].as_u64().context("no run")?]);
        assert_eq!(deliver(seen)?["event"], "stopped");
        assert_eq!(seen.switches.answers.load(Ordering::Relaxed), answer);
        assert_eq!(repo.leaving()?, at_work);
        let phase =
            "SELECT body -> '$.phase' FROM line WHERE json_array_length(body, '$.group') = 3";
        let phase = repo
            .read::<Value>(phase, [])?
            .pop()
            .context("nothing in hand")?;
        let expected = ["publishing", "checking", "merging", "monitoring"][answer as usize - 1];
        assert!(phase[expected].is_string(), "{phase} instead of {expected}");
        succeed(second, &repo, seen, |next| {
            assert_eq!(deliver(next)?["outcome"], "landed");
            assert!(repo.deliveries()?.is_empty());
            assert_eq!(repo.leaving()?, at_work, "waited for the last step");
            seen.switches.is_held.store(false, Ordering::Relaxed);
            idle::until("the last step", || {
                repo.leaving().is_ok_and(|runs| runs.is_empty())
            })
        })
    })?;
    let pushed = stacked::pushed(dir.path())?;
    assert_eq!(pushed.len(), 4, "pushed twice or not at all: {pushed:?}");
    stacked::check_landed(&repo, &ids)
}

fn inherited(case: Sample) -> Result<()> {
    let (dir, home) = (tempdir()?, tempdir()?);
    let repo = Arc::new(init(dir.path(), case)?);
    for name in ["other.py", "third.py"] {
        add(&repo, name, case.source)?;
    }
    let test = Some(case.probe.into());
    report(&repo, "a limit is not kept", Some(case.path), test)?;
    let mut held = Held::new();
    let mut words = Vec::new();
    let (stage, heard) = Stage::<false>::new(&repo, home.path(), false);
    let room = stage.pace()?.room;
    assert_eq!(room, 2);
    for _ in 0..room {
        let task = controller(&repo, &mut |_| {}).pick(&mut held, &[])?;
        words.push(repo.leave(task.context("no work")?.run, None)?);
    }
    assert_eq!(repo.working()?[0].action, Action::Prove);
    let settings = Settings {
        once: true,
        hunts_per_day: 2,
        ..settings(home.path())
    };
    symbiote_service::run(&repo, &settings, &stage)?;
    assert!(!heard.try_iter().any(|event| event["event"] == "dispatch"));
    assert_eq!(repo.working()?.len(), room);
    drop(words);
    Ok(())
}

fn abandoned(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    pair::waiting(&repo, case)?;
    let team = Team {
        model: resume::AnyStage(case, "supported"),
        sandbox: Checks(case),
    };
    let task = controller(&repo, &mut |_| {}).pick(&mut Held::new(), team.models())?;
    let run = task.context("no work")?.run;
    let word = fs::File::create(repo.state_dir.join(format!("leaving-{run}")))?;
    word.try_lock()?;
    let mut old = std::process::Command::new("sleep")
        .arg(PATIENCE.as_secs().to_string())
        .stdout(word)
        .spawn()?;
    assert_eq!(repo.leaving()?, BTreeSet::from([run]));
    attached(stop!(), &repo, false, 1, |seen| {
        assert!(seen.rests()?);
        assert_eq!(repo.working()?.first().map(|job| job.id), Some(run));
        assert!(repo.recover_workers()?.is_empty(), "took a step at work");
        old.kill()?;
        assert!(!old.wait()?.success());
        assert_eq!(seen.until("dispatch")?["id"], run, "left it behind");
        seen.until("ready")?;
        Ok(())
    })
}

fn handed_in(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    add(&repo, "other.py", case.source)?;
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let is_first = seen.until("reserved")?["path"] == case.path;
        let path = [case.path, "other.py"][usize::from(is_first)];
        let told = report(&repo, "a limit is not kept", Some(path), None)?;
        assert_eq!(seen.until("reserved")?["path"], ".", "no search first");
        assert_eq!(repo.hunts_today()?, 1, "counted a search");
        let working: Vec<_> = repo.working()?.iter().map(|run| run.id).collect();
        assert_eq!(working.first(), Some(&1), "waited for the long hunt");
        pair::submit(&repo, case)?;
        seen.switches.is_held.store(false, Ordering::Relaxed);
        seen.until("ready")?;
        assert_eq!(repo.inspect(2, false)?["run"]["row"], told["id"]);
        Ok(())
    })
}

fn disk_wait(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    pair::waiting(&repo, case)?;
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.fill_disk.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("dispatch")?["id"], 2);
        let notice = seen.until(Unavailable::FULL.0)?;
        assert!(
            notice["message"]
                .as_str()
                .is_some_and(|s| s.contains("disk"))
        );
        assert!(notice["wait_secs"].as_u64().is_some_and(|secs| secs > 0));
        seen.wake()?;
        idle::until("a second look at the disk", || {
            seen.switches.waits.load(Ordering::Relaxed) > 0
        })?;
        assert_eq!(repo.last_run()?, 2);
        assert!(repo.working()?.is_empty(), "the first step never finished");
        assert!(repo.approvals()?.is_empty(), "worked on a full disk");
        assert!(seen.heard.try_iter().all(|v| v["event"] == "finished"));
        seen.switches.fill_disk.store(false, Ordering::Relaxed);
        assert_eq!(seen.heard.recv_timeout(PATIENCE)?["event"], "working");
        seen.until("ready")?;
        assert_eq!(repo.approvals()?.len(), 1);
        Ok(())
    })
}

fn crowded(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    for folder in ["other", "third"] {
        fs::create_dir(dir.path().join(folder))?;
        add(&repo, &format!("{folder}/{}", case.path), case.source)?;
    }
    attached(stop!(), &repo, true, 2, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let target = seen.until("reserved")?["path"].take();
        let elsewhere = Origin {
            project: "elsewhere".into(),
            run: 1,
            attempt: 1,
            step: "any".into(),
        };
        let pace = Pace::acquire_in(seen.home, None)?;
        let send = |_| {
            pace.send("any", Some(&elsewhere))?
                .ok()
                .context("held back")
        };
        let sent = (0..6).map(send).collect::<Result<Vec<_>>>()?;
        assert_eq!(pace.runs_elsewhere(&repo.project())?, 1);
        for _ in 0..2 {
            assert_eq!(seen.until("dispatch")?["action"], "hunt", "an empty place");
        }
        assert_eq!(repo.working()?.len(), 2);
        let paths = [case.path, "other/clamp.py", "third/clamp.py"];
        let path = paths
            .into_iter()
            .find(|path| target == *path)
            .context("unknown path")?;
        pair::submit(&repo, Sample { path, ..case })?;
        seen.switches.is_held.store(false, Ordering::Relaxed);
        assert!(seen.rests()?);
        assert!(!repo.approvals()?.is_empty(), "the find got no place");
        assert_eq!(repo.hunts_today()?, 2, "hunting never had its turn");
        for sent in &sent {
            pace.settle(sent, &Charge::Refused)?;
        }
        Ok(())
    })
}

fn full_models(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    for name in ["other.py", "third.py"] {
        add(&repo, name, case.source)?;
    }
    attached(stop!(), &repo, true, 2, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.holds_proof.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        for _ in 0..2 {
            assert_eq!(seen.until("dispatch")?["action"], "hunt");
        }
        let busy = repo.working()?;
        let mut files = [case.path, "other.py", "third.py"].into_iter();
        let path = files.find(|path| busy.iter().all(|run| run.target != *path));
        report(&repo, "a limit is off", path, Some(case.probe.into()))?;
        seen.wake()?;
        let next = seen.until("dispatch")?;
        let working = repo.working()?;
        seen.switches.holds_proof.store(false, Ordering::Relaxed);
        seen.switches.is_held.store(false, Ordering::Relaxed);
        assert_eq!(next["action"], "prove");
        assert_eq!(working.len(), 3, "a proof waited for a model");
        Ok(())
    })
}

fn full_rechecks(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    crate::delivery::preflight(&repo)?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: resume::AnyStage(case, "supported"),
        sandbox: Checks(case),
    };
    let run = controller(&repo, &mut |_| {}).round(&mut team)?;
    let id = run.context("missing approval")?.ticket.id;
    for name in ["other.py", "third.py"] {
        add(&repo, name, case.source)?;
    }
    add(&repo, case.path, &format!("extra = 1\n{}", case.source))?;
    let mut host = rebase::MemHost::at(repo.base()?.head);
    for _ in 0..2 {
        repo.accept(id, || Ok(&mut host))?;
    }
    assert!(repo.is_recheck_due(symbiote_engine::now_ms()?));
    attached(stop!(), &repo, true, 3, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.holds_proof.store(true, Ordering::Relaxed);
        seen.switches.holds_verify.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let mut hunts = 0;
        let mut picks = 0;
        seen.wait_for("verification beside two hunts", |event| {
            if event["event"] == "dispatch" && event["action"] == "hunt" {
                hunts += 1;
            }
            if event["event"] == "flow" && event["slot"] == 6 && event["pool"] == 1 {
                assert_eq!(event["checks"], true);
                picks += 1;
            }
            if hunts == 2 && picks == 1 {
                seen.switches.holds_proof.store(false, Ordering::Relaxed);
            }
            Ok(picks == 2)
        })?;
        assert_eq!(hunts, 2);
        let busy = repo.working()?;
        let hunting = busy.iter().filter(|job| job.action == Action::Hunt);
        assert_eq!(hunting.count(), 2);
        Ok(())
    })
}

fn beside_proof(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    add(&repo, "other.py", case.source)?;
    report(
        &repo,
        "a limit is not kept",
        Some(case.path),
        Some(case.probe.into()),
    )?;
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        let limit = r#"{"BOUNDLESS_API_KEY":{"requests_at_once":1}}"#;
        fs::write(seen.home.join("budget.json"), limit)?;
        let pace = Pace::acquire_in(seen.home, Some(Box::new(Offer::Free)))?;
        assert_eq!((pace.width(), pace.room), (1, 2));
        seen.switches.is_fruitless.store(true, Ordering::Relaxed);
        seen.switches.holds_proof.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.until("dispatch")?["action"], "prove");
        assert_eq!(seen.until("dispatch")?["action"], "hunt");
        assert_eq!(repo.working()?[0].action, Action::Prove);
        pair::submit(&repo, case)?;
        seen.switches.holds_proof.store(false, Ordering::Relaxed);
        assert!(seen.rests()?);
        Ok(())
    })
}

fn out_of_money(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    pair::waiting(&repo, case)?;
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        seen.switches.is_costly.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        assert_eq!(seen.steps()?, ["hunt", "prove"]);
        assert_eq!(repo.hunts_today()?, 1, "another hunt could start");
        for steps in [
            &["judge"][..],
            &["repair", "verify"],
            &["review", "publish"],
        ] {
            fill(seen.home, 3.0)?;
            seen.wake()?;
            assert_eq!(seen.steps()?, steps);
        }
        assert_eq!(repo.approvals()?.len(), 1, "a finished fix lies about");
        add(&repo, "other.py", case.source)?;
        let probe = format!("{}\nother = 1\n", case.probe);
        report(&repo, "a limit is off", None, None)?;
        report(&repo, "another limit", Some("other.py"), Some(probe))?;
        seen.wake()?;
        assert_eq!(seen.steps()?, ["prove"], "a proof waited for money");
        let waiting = open_bugs(&repo, false)?.len();
        assert_eq!(waiting, 1, "a row was taken without money");
        let next = || seen.heard.recv_timeout(Duration::from_secs(2));
        let mut late = 0;
        while next().is_ok() {
            late += 1;
            assert!(late < LATE_CALLS_MAX, "asks again without a pause");
            assert!(seen.steps()?.is_empty(), "a late call to wake found work");
        }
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
    let soon_ms = symbiote_engine::now_ms()? + 1000 * DELIVERY_WAIT_SECS;
    let fix = seen.repo.deliveries()?;
    assert!(fix[0].after_ms > soon_ms, "asks without a pause");
    seen.nudge()?;
    seen.until("github_attention")?;
    assert_eq!(seen.logins(), 2, "asked again with a refused sign-in");
    seen.switches.is_lost.store(true, Ordering::Relaxed);
    seen.switches.is_reachable.store(true, Ordering::Relaxed);
    seen.switches.revision.store(1, Ordering::Relaxed);
    seen.nudge()?;
    seen.until("github_attention")?;
    seen.nudge()?;
    seen.until("github_login_pending")?;
    assert_eq!(seen.logins(), 4, "went on with a lost connection");
    Ok(())
}

fn keeps_quiet(seen: &Loop<'_>) -> Result<()> {
    let logins = seen.logins();
    seen.switches.is_quiet.store(true, Ordering::Relaxed);
    for _ in 0..2 {
        seen.nudge()?;
        seen.until("github_attention")?;
    }
    assert_eq!(seen.logins(), logins, "signed in again in a pause");
    seen.switches.is_quiet.store(false, Ordering::Relaxed);
    Ok(())
}

fn connected(origin: &Repo) -> Result<Connection> {
    origin.git(&["config", "receive.denyCurrentBranch", "ignore"])?;
    origin.git(&["config", "receive.denyNonFastForwards", "true"])?;
    let url = format!("file://{}", origin.root.display());
    let connected = connect(Path::new(&url), Access::Preview)?;
    let repo = &connected.repo;
    crate::delivery::preflight(repo)?;
    repo.git(&["config", "user.name", "Host"])?;
    repo.git(&["config", "user.email", "host@localhost"])?;
    Ok(connected)
}

fn switched(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let origin = init(dir.path(), case)?;
    add(&origin, "other.py", case.source)?;
    add(&origin, "third.py", case.source)?;
    let connected = connected(&origin)?;
    let repo = Arc::new(connected.repo.clone());
    attached(stop!(), &repo, true, 1, |seen| {
        seen.until("sandbox_unavailable")?;
        let old = seen.switches;
        let limit = r#"{"BOUNDLESS_API_KEY":{"requests_at_once":2}}"#;
        fs::write(seen.home.join("budget.json"), limit)?;
        old.three.store(true, Ordering::Relaxed);
        old.is_held.store(true, Ordering::Relaxed);
        old.holds_merge.store(true, Ordering::Relaxed);
        old.revision.store(1, Ordering::Relaxed);
        old.is_reachable.store(true, Ordering::Relaxed);
        old.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let hunt = seen.until("reserved")?["path"].take();
        let paths = [case.path, "other.py", "third.py"];
        let paths: Vec<_> = paths.into_iter().filter(|path| hunt != *path).collect();
        assert_eq!(seen.until("dispatch")?["action"], "hunt");
        report(&repo, "one limit", Some(paths[0]), Some(case.probe.into()))?;
        let partner = |path| pair::submit(&repo, Sample { path, ..case });
        partner(paths[0])?;
        idle::until("a merge", || old.merges.load(Ordering::Relaxed) == 1)?;
        old.holds_verify.store(true, Ordering::Relaxed);
        let probe = format!("{}\nthird = 1", case.probe);
        report(&repo, "a second limit", Some(paths[1]), Some(probe))?;
        partner(paths[1])?;
        idle::until("a verification", || {
            repo.active_steps()
                .is_ok_and(|steps| steps.contains(&(4, Action::Verify)))
        })?;
        let notice = repo.state_dir.join("service.json");
        let saved = fixture_bytes(&notice)?;
        fs::write(&notice, b"{}")?;
        assert!(symbiote_service::take_over(seen.home, &repo).is_err());
        fs::write(&notice, saved)?;
        symbiote_service::take_over(seen.home, &repo)?;
        seen.until("stopped")?;
        assert!(!seen.stop.load(Ordering::Relaxed));
        assert_eq!(repo.inherited()?, (BTreeSet::from([1, 2, 4]), Some(2)));
        let pace = Pace::acquire_in(seen.home, None)?;
        let second = pace.send("any", None)?.ok().context("lost a request")?;
        assert!(pace.send("any", None)?.is_err(), "ignored the old request");
        pace.settle(&second, &Charge::Refused)?;
        report(&repo, "another limit", None, None)?;
        report(
            &repo,
            "more work",
            Some(case.path),
            Some(format!("{}\nx = 2", case.probe)),
        )?;
        succeed(stop!(), &repo, seen, |next| overlap(seen, next))?;
        assert_eq!(old.merges.load(Ordering::Relaxed), 1);
        assert!(
            seen.heard
                .try_iter()
                .all(|event| event["event"] != "dispatch")
        );
        Ok(())
    })
}

fn overlap(seen: &Loop<'_>, next: &Loop<'_>) -> Result<()> {
    let repo = seen.repo;
    assert_eq!(next.until("dispatch")?["id"], 6);
    assert_eq!(repo.leaving()?.len(), 3);
    let active = "SELECT json_quote(id) FROM request WHERE run = 1 AND next_ms IS NULL
        AND charge IS NULL";
    assert_eq!(store(seen.home).read::<u64>(active, [])?.len(), 1);
    seen.switches.is_held.store(false, Ordering::Relaxed);
    seen.switches.holds_verify.store(false, Ordering::Relaxed);
    idle::until("the last delivery alone", || {
        repo.leaving().is_ok_and(|left| left == BTreeSet::from([2]))
    })?;
    seen.switches.holds_merge.store(false, Ordering::Relaxed);
    idle::until("the old loop to end", || {
        repo.leaving().is_ok_and(|left| left.is_empty())
    })?;
    assert_eq!(seen.switches.merges.load(Ordering::Relaxed), 1);
    assert_eq!(next.switches.merges.load(Ordering::Relaxed), 0);
    assert!(fixes(repo, true)?.contains(&2) || repo.inspect(2, false)?["delivery"].is_object());
    for (id, action, result) in [(1, "hunt", "found"), (4, "verify", "passed")] {
        let run = repo.inspect(id, false)?;
        let stages = run["stages"].as_array().context("missing stages")?;
        let done: Vec<_> = stages
            .iter()
            .filter(|stage| stage["action"] == action)
            .collect();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0]["result"], result);
    }
    Ok(())
}

fn checked_beside(case: Sample) -> Result<()> {
    checked_while_working(case, true)?;
    checked_while_working(case, false)
}

fn checked_while_working(case: Sample, local: bool) -> Result<()> {
    let dir = tempdir()?;
    let origin = init(dir.path(), case)?;
    add(&origin, "other.py", case.source)?;
    let connected = connected(&origin)?;
    let repo = Arc::new(connected.repo.clone());
    if local {
        rebase::project::local_policy(&repo)?;
    }
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: resume::AnyStage(case, "supported"),
        sandbox: Checks(case),
    };
    let run = controller(&repo, &mut |_| {})
        .round(&mut team)?
        .context("no fix")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let fix = run.ticket.id;
    let path = [case.path, "other.py"][usize::from(run.ticket.target == case.path)];
    let (begun, go) = (repo.state_dir.join("begun"), repo.state_dir.join("go"));
    crate::delivery::check_with(&repo, [WAITS, WAITS_DIGEST])?;
    attached_with::<false>(stop!(), &repo, false, 1, local, |seen| {
        seen.switches.revision.store(1, Ordering::Relaxed);
        seen.switches.is_reachable.store(true, Ordering::Relaxed);
        seen.switches.holds_proof.store(true, Ordering::Relaxed);
        idle::until("the check before the merge", || begun.exists())?;
        let probe = format!("{}\nsecond = 1", case.probe);
        let next = report(&repo, "a limit is off", Some(path), Some(probe))
            .and_then(|_| seen.wake())
            .and_then(|_| seen.until("dispatch"));
        fs::write(&go, "")?;
        let next = next?;
        assert_eq!(next["action"], "prove");
        assert_ne!(next["id"], fix);
        idle::until("the merge", || {
            repo.inspect(fix, false)
                .is_ok_and(|run| run["outcome"] == "landed")
        })
    })
}

fn panicked(case: Sample) -> Result<()> {
    let (dir, home) = (tempdir()?, tempdir()?);
    let repo = Arc::new(init(dir.path(), case)?);
    let (flag, stop) = stop!();
    let settings = Settings {
        stop,
        ..settings(home.path())
    };
    let (stage, _heard) = Stage::<false>::new(&repo, home.path(), false);
    let switches = &stage.upstream.switches;
    switches.is_broken.store(true, Ordering::Relaxed);
    std::thread::scope(|scope| {
        let service = scope.spawn(|| symbiote_service::run(&repo, &settings, &stage));
        let ended = idle::until("the end", || service.is_finished());
        flag.store(true, Ordering::Relaxed);
        assert!(service.join().is_err(), "nothing broke");
        ended
    })
}

fn restarted(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let origin = init(dir.path(), case)?;
    add(&origin, "note.md", "a change")?;
    let connected = connected(&origin)?;
    let repo = Arc::new(connected.repo.clone());
    pair::waiting(&repo, case)?;
    attached(stop!(), &repo, false, 1, |seen| {
        seen.until("ready")?;
        Ok(())
    })?;
    assert!(!repo.deliveries()?.is_empty(), "nothing waits");
    let ledger = repo.state_dir.join("advisory-ledger.json");
    if ledger.exists() {
        fs::remove_file(&ledger)?;
    }
    let base = origin.base()?;
    origin.git(&["checkout", "-q", "--detach"])?;
    assert!(repo.upstream_current()?);
    origin.git(&["checkout", "-q", "--detach", "HEAD^"])?;
    assert!(repo.upstream_current().is_err());
    origin.git(&["checkout", "-qb", "trunk", "main"])?;
    attached(stop!(), &repo, false, 1, |seen| {
        let changed = "The default branch changed. Check the branch name.";
        let rewound = "The default branch moved back. Reconcile the checkout.";
        seen.until(changed)?;
        assert_eq!(symbiote_service::status(&repo)?["event"], changed);
        origin.git(&["update-ref", "refs/heads/main", "main^"])?;
        origin.git(&["checkout", "-q", "main"])?;
        seen.wake()?;
        seen.until(rewound)?;
        assert_eq!(symbiote_service::status(&repo)?["event"], rewound);
        assert!(repo.refresh().is_err());
        assert_eq!(repo.base()?, base);
        assert_eq!(seen.logins(), 0, "started a delivery on the wrong branch");
        origin.git(&["update-ref", "refs/heads/main", &base.head])?;
        idle::until("a look for known holes", || ledger.exists())?;
        assert!(!repo.deliveries()?.is_empty(), "nothing waited");
        seen.switches.needs_review.store(true, Ordering::Relaxed);
        seen.switches.is_reachable.store(true, Ordering::Relaxed);
        seen.switches.revision.store(1, Ordering::Relaxed);
        seen.wake()?;
        let id = seen.until("manual_delivery")?["id"].clone();
        repo.wake_deliveries()?;
        assert!(repo.deliveries()?.is_empty());
        let fix = repo.next(symbiote_engine::now_ms()?)?.context("lost fix")?;
        assert_eq!(fix["id"], id);
        assert!(fix["proposal"]["commit"].is_string());
        Ok(())
    })
}

fn delivered(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let origin = init(dir.path(), case)?;
    let connected = connected(&origin)?;
    let repo = Arc::new(connected.repo.clone());
    pair::waiting(&repo, case)?;
    attached(stop!(), &repo, false, 1, |seen| {
        signs_in(seen)?;
        let proposal = repo.deliveries()?[0].run.context("missing run")?;
        assert!(!seen.rests()?, "forgot a finished fix");
        add(&origin, "other.py", case.source)?;
        seen.switches.is_reachable.store(true, Ordering::Relaxed);
        for nr in 0..rebase::SETTLE_STEPS_MAX {
            seen.wake()?;
            if seen.rests()? {
                break;
            }
            if nr == 0 {
                keeps_quiet(seen)?;
            }
        }
        let run = repo.inspect(proposal, false)?;
        assert_eq!(run["outcome"], "landed", "{}", run["prior_attempts"]);
        assert_ne!(run["prior_attempts"], Value::Null, "moved without a check");
        let approved = "SELECT json_array(state, outcome) FROM line WHERE kind = 'approval'";
        let approved = repo.read::<Value>(approved, [])?;
        assert_eq!(approved, [json!(["done", "landed"])]);
        assert_eq!(repo.base()?.head, origin.base()?.head);
        assert_eq!(origin.git(&["rev-list", "--count", "main"])?, "3");
        let fixed = origin.git(&["show", &format!("main:{}", case.path)])?;
        assert!(fixed.contains(case.after));
        seen.switches.unreadable.store(true, Ordering::Relaxed);
        let mut warnings = 0;
        for _ in 0..2 {
            seen.wake()?;
            seen.wait_for("work beside missing checks", |event| {
                warnings += usize::from(event["event"] == "main_checks_unavailable");
                Ok(event["event"] == "daily_limit")
            })?;
        }
        assert_eq!(warnings, 1);
        seen.switches.unreadable.store(false, Ordering::Relaxed);
        seen.switches.is_lost.store(true, Ordering::Relaxed);
        add(&origin, "more.py", case.source)?;
        seen.nudge()?;
        assert_eq!(seen.until("github_attention")?["wait_secs"], 1);
        assert!(seen.rests()?);
        assert_eq!(repo.base()?.head, origin.base()?.head, "left behind main");
        let logins = seen.logins();
        seen.switches.is_reachable.store(true, Ordering::Relaxed);
        assert!(seen.rests()?, "slept through a login");
        assert_eq!(seen.logins(), logins, "dropped a pending login");
        keeps_quiet(seen)
    })
}

struct ReloadMachine;

static RELOAD_SEQ: AtomicU64 = AtomicU64::new(0);
static RELOAD_CHECKS: AtomicUsize = AtomicUsize::new(0);

impl Machine for ReloadMachine {
    fn check_home(&self) -> Result<PathBuf> {
        let seq = RELOAD_SEQ.load(Ordering::Acquire);
        Ok(std::env::temp_dir().join(format!("check-reload-{}-{seq}", std::process::id())))
    }

    fn check_room(&self) -> (u64, u64) {
        (10_737_418_240, 10_737_418_240)
    }

    fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        kept: [usize; 2],
        secs: u64,
    ) -> Result<process::Ran> {
        if args[0] == "check" {
            RELOAD_CHECKS.fetch_add(1, Ordering::SeqCst);
        }
        FOLDERS.call(args, input, kept, secs)
    }
}

#[derive(Default)]
struct StubState {
    stop_server: AtomicBool,
    in_replacement: AtomicBool,
    drop_turn1: AtomicBool,
    turn1_started: AtomicBool,
    release_turn1: AtomicBool,
    saw_noted: AtomicBool,
    old_turn1: AtomicUsize,
    old_turn2: AtomicUsize,
    new_turn1: AtomicUsize,
    new_turn2: AtomicUsize,
}

struct ReloadHost {
    home: PathBuf,
    api: String,
    stop_flag: &'static AtomicBool,
    stop: fn() -> bool,
    upstream: Upstream,
    told: SyncSender<Value>,
    lease: Option<Lease>,
}

impl Host for ReloadHost {
    type Access = Door;
    const MACHINE: &'static dyn Machine = &ReloadMachine;
    const LOOK_SECS: u64 = 1;
    const PILE_CLOCK: fn() -> Result<u64> = super::later;

    fn access(&self) -> Door {
        Door(self.upstream.clone(), None)
    }

    fn pace(&self) -> Result<Pace> {
        Pace::acquire_in(&self.home, Some(Box::new(Offer::Three)))
    }

    fn workers<'a>(&self, pace: &'a Pace) -> Result<impl Workers + 'a> {
        use symbiote_providers::boundless as api;
        use symbiote_providers::sandbox::Local;

        let auth = api::Keys::from([(
            symbiote_engine::process::MODEL_KEY.to_owned(),
            "stub-key".to_owned(),
        )]);
        let team = Team {
            model: api::Boundless::at(&self.api, auth, pace, self.stop),
            sandbox: Local(&ReloadMachine, self.stop),
        };
        Ok(symbiote_providers::Updating {
            team,
            source: advisory::Feed::Silent,
        })
    }

    fn settle_due(&self, _due: Vec<symbiote_core::request::Sent>) -> Result<bool> {
        Ok(false)
    }

    fn tidy(&self, project: &str) -> Result<()> {
        machine::tidy(&ReloadMachine, project, None)
    }

    fn advisories(&self) -> impl AdvisorySource + Send + 'static {
        advisory::Feed::Silent
    }

    fn show(&self, event: Event) {
        self.report(json!(event));
    }

    fn report(&self, value: Value) {
        let sent = self.told.try_send(value);
        let is_full = matches!(sent, Err(TrySendError::Full(_)));
        assert!(!is_full, "the reload loop talks without end");
    }

    fn leave(&self) -> Result<()> {
        self.lease.iter().try_for_each(Lease::end)?;
        self.stop_flag.store(true, Ordering::Release);
        assert!((self.stop)());
        Ok(())
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Result<(String, Vec<u8>)> {
    use std::io::Read;

    const HEAD_MAX: usize = 64 * 1024;
    const BODY_MAX: usize = 2 * 1024 * 1024;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    while header_end.is_none() {
        let n = stream.read(&mut chunk)?;
        ensure!(n > 0, "closed before headers");
        buf.extend_from_slice(&chunk[..n]);
        ensure!(buf.len() <= HEAD_MAX + BODY_MAX, "oversized request");
        header_end = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|pos| pos + 4);
    }
    let header_end = header_end.expect("header boundary");
    let head = std::str::from_utf8(&buf[..header_end])?;
    let line = head
        .lines()
        .next()
        .context("missing request line")?
        .to_owned();
    let content_len = head
        .lines()
        .skip(1)
        .find_map(|l| {
            let (name, val) = l.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| val.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    ensure!(content_len <= BODY_MAX, "oversized body");
    while buf.len() - header_end < content_len {
        let n = stream.read(&mut chunk)?;
        ensure!(n > 0, "closed mid body");
        buf.extend_from_slice(&chunk[..n]);
    }
    assert!(buf.len() >= header_end + content_len);
    Ok((line, buf[header_end..header_end + content_len].to_vec()))
}

fn serve_turn1(mut stream: std::net::TcpStream, state: &StubState) -> Result<()> {
    use std::io::Write;

    let drop_now = state.drop_turn1.load(Ordering::Acquire);
    if !drop_now {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
            Connection: close\r\n\r\n: keepalive\n\n";
        stream.write_all(head.as_bytes())?;
        stream.flush()?;
    }
    state.turn1_started.store(true, Ordering::Release);
    for _ in 0..POLLS_MAX {
        if state.release_turn1.load(Ordering::Acquire) || state.stop_server.load(Ordering::Acquire)
        {
            break;
        }
        std::thread::sleep(POLL);
    }
    if drop_now {
        return Ok(());
    }
    let call = json!({
        "choices": [{
            "delta": {"tool_calls": [{
                "index": 0, "id": "call_0", "type": "function",
                "function": {"name": "run", "arguments": "{\"command\":\"echo noted\"}"}
            }]},
            "finish_reason": "tool_calls"
        }]
    });
    let usage = json!({
        "choices": [],
        "usage": {"prompt_tokens": 1000, "completion_tokens": 50,
            "prompt_tokens_details": {"cached_tokens": 200}}
    });
    let tail = format!("data: {call}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    stream.write_all(tail.as_bytes())?;
    Ok(stream.flush()?)
}

fn serve_turn2(mut stream: std::net::TcpStream, payload: &Value, state: &StubState) -> Result<()> {
    use std::io::Write;

    if payload["messages"].to_string().contains("noted") {
        state.saw_noted.store(true, Ordering::Release);
    }
    let reply = json!({"choices": [{"delta": {"content": "{\"finding\":null}"},
        "finish_reason": "stop"}]});
    let usage = json!({"choices": [], "usage": {"prompt_tokens": 1200, "completion_tokens": 20,
        "prompt_tokens_details": {"cached_tokens": 800}}});
    let out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
         data: {reply}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
    );
    stream.write_all(out.as_bytes())?;
    Ok(stream.flush()?)
}

fn handle_stub_connection(mut stream: std::net::TcpStream, state: &StubState) -> Result<()> {
    use std::io::Write;

    let (line, body) = read_http_request(&mut stream)?;
    if line.starts_with("GET /v1/requests") {
        let empty = r#"{"data":[],"has_more":false}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\
             Content-Length: {}\r\n\r\n{empty}",
            empty.len()
        );
        stream.write_all(reply.as_bytes())?;
        return Ok(stream.flush()?);
    }
    ensure!(line.starts_with("POST /v1/chat/completions"), "odd {line}");
    let payload: Value = serde_json::from_slice(&body)?;
    let has_tool = payload["messages"]
        .as_array()
        .is_some_and(|msgs| msgs.iter().any(|m| m["role"] == "tool"));
    let is_new = state.in_replacement.load(Ordering::Acquire);
    let counter = match (is_new, has_tool) {
        (false, false) => &state.old_turn1,
        (false, true) => &state.old_turn2,
        (true, false) => &state.new_turn1,
        (true, true) => &state.new_turn2,
    };
    counter.fetch_add(1, Ordering::SeqCst);
    if has_tool {
        serve_turn2(stream, &payload, state)
    } else {
        serve_turn1(stream, state)
    }
}

struct StopStub<'a>(&'a StubState);

impl Drop for StopStub<'_> {
    fn drop(&mut self) {
        self.0.release_turn1.store(true, Ordering::Release);
        self.0.stop_server.store(true, Ordering::Release);
    }
}

fn with_reload_stub(
    drop_turn1: bool,
    act: impl FnOnce(String, &Arc<StubState>) -> Result<()>,
) -> Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    assert!(addr.port() > 0);
    listener.set_nonblocking(true)?;
    let state = Arc::new(StubState::default());
    state.drop_turn1.store(drop_turn1, Ordering::Release);
    let api = format!("http://{addr}/v1");
    let server_state = state.clone();
    std::thread::scope(|scope| {
        let server = scope.spawn(move || {
            std::thread::scope(|conns| {
                for _ in 0..POLLS_MAX {
                    if server_state.stop_server.load(Ordering::Acquire) {
                        break;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let s = server_state.clone();
                            conns.spawn(move || {
                                if let Err(err) = handle_stub_connection(stream, &s) {
                                    eprintln!("stub error: {err:#}");
                                }
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(POLL);
                        }
                        Err(_) => break,
                    }
                }
            });
        });
        let _guard = StopStub(&state);
        let result = act(api, &state);
        drop(_guard);
        server.join().expect("stub server");
        result
    })
}

fn run_reload_loop(
    (flag, stop): Stop,
    repo: &Arc<Repo>,
    home: &Path,
    api: &str,
    hunts_per_day: u32,
    setup: impl FnOnce(&Switches),
    act: impl FnOnce(&Loop<'_>) -> Result<()>,
) -> Result<()> {
    let (told, heard) = sync_channel(EVENTS_MAX);
    let switches = Arc::new(Switches::default());
    setup(&switches);
    let upstream = Upstream {
        repo: repo.clone(),
        stop: Some(flag),
        switches,
    };
    let host = ReloadHost {
        home: home.to_owned(),
        api: api.to_owned(),
        stop_flag: flag,
        stop,
        upstream,
        told,
        lease: Some(repo.lease(LEASE_WAIT)?),
    };
    let settings = Settings {
        hunts_per_day,
        stop,
        ..settings(home)
    };
    let seen = Loop {
        repo,
        home,
        switches: &host.upstream.switches,
        heard,
        stop: flag,
    };
    std::thread::scope(|scope| {
        let service = scope.spawn(|| symbiote_service::run(repo, &settings, &host));
        let acted = act(&seen);
        drop(seen);
        let ended = service.join();
        ended.map_err(|_| anyhow::anyhow!("reload loop panicked"))??;
        acted
    })
}

fn lock_check_slot_zero() -> Result<(PathBuf, Lease)> {
    use std::io::Write;
    use symbiote_core::schedule::{CHECK_MARGIN_BYTES, CheckPlace};

    RELOAD_SEQ.fetch_add(1, Ordering::SeqCst);
    RELOAD_CHECKS.store(0, Ordering::SeqCst);
    let check_home = ReloadMachine.check_home()?;
    let _ = fs::remove_dir_all(&check_home);
    fs::create_dir(&check_home)?;
    let usable = 10_737_418_240 - CHECK_MARGIN_BYTES;
    let mut file0 = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(check_home.join("check-0.lock"))?;
    let held0 = Lease::of(file0.try_clone()?)?.context("missing check-0.lock")?;
    file0.write_all(
        &CheckPlace {
            ticket: 1,
            bytes: usable,
            is_running: true,
        }
        .save(),
    )?;
    assert!(check_home.is_dir());
    Ok((check_home, held0))
}

fn verify_overlap_saved(
    repo: &Repo,
    home: &Path,
    (merge_run, prove_run, hunt_run): (u64, u64, u64),
    stub: &StubState,
) -> Result<()> {
    assert_eq!(stub.old_turn1.load(Ordering::SeqCst), 1);
    assert_eq!(stub.old_turn2.load(Ordering::SeqCst), 0);
    assert_eq!(RELOAD_CHECKS.load(Ordering::SeqCst), 0);
    let talk = repo.read::<Value>(
        "SELECT record FROM talk WHERE run = ?1 AND who = 'hunt'",
        [hunt_run],
    )?;
    assert_eq!(talk.len(), 1, "missing hunt talk row");
    let text = talk[0].to_string();
    assert!(text.contains("echo noted"), "missing turn 1 reply: {text}");
    assert!(text.contains("noted"), "missing tool output: {text}");
    let charges = store(home).read::<Charge>(
        "SELECT charge FROM request WHERE run = ?1 AND charge IS NOT NULL",
        [hunt_run],
    )?;
    assert_eq!(charges.len(), 1, "missing turn 1 ledger charge");
    assert!(matches!(charges[0], Charge::Answered(n) if n > 0));
    let sql = "SELECT json_array(cut_offs, after_ms) FROM next WHERE run = ?1";
    assert_eq!(repo.read::<[u64; 2]>(sql, [hunt_run])?, [[0, 0]]);
    assert_eq!(repo.read::<[u64; 2]>(sql, [prove_run])?, [[0, 0]]);
    let landed = repo.inspect(merge_run, false)?;
    let is_merged = fixes(repo, true)?.contains(&merge_run)
        || (landed["delivery"]["outcome"] == "landed" && landed["delivery"]["merged"].is_string());
    assert!(is_merged, "in-flight merge lost: {landed}");
    Ok(())
}

fn prepare_overlap_repo(origin_dir: &Path, home: &Path) -> Result<(Connection, u64)> {
    use symbiote_providers::sandbox::Local;

    let case = sample(Runtime::Python);
    let origin = init(origin_dir, case)?;
    add(&origin, "other.py", case.source)?;
    add(&origin, "third.py", case.source)?;
    let connected = connected(&origin)?;
    let repo = &connected.repo;
    pair::waiting(repo, case)?;
    let mut prep_team = Team {
        model: resume::AnyStage(case, "supported"),
        sandbox: Checks(case),
    };
    let ready = controller(repo, &mut |_| {})
        .round(&mut prep_team)?
        .context("missing approval")?;
    assert_eq!(ready.outcome, Outcome::Ready);
    let later = symbiote_engine::now_ms()? + 3_600_000;
    repo.write(
        "UPDATE line SET after_ms = ?1 WHERE kind = 'approval'",
        [later],
    )?;
    let plan = repo.plan(repo.discover(Some(Runtime::Python))?, Runtime::Python)?;
    Local(&ReloadMachine, || false).prepare(&plan, &repo.snapshot(&plan)?)?;
    let limit = r#"{"BOUNDLESS_API_KEY":{"requests_at_once":3}}"#;
    fs::write(home.join("budget.json"), limit)?;
    Ok((connected, ready.ticket.id))
}

fn wait_for_overlap_active(
    seen: &Loop<'_>,
    stub: &StubState,
    lock1: &Path,
    turns: usize,
) -> Result<(u64, u64)> {
    idle::until("hunt turn 1 open", || {
        stub.turn1_started.load(Ordering::Acquire)
    })?;
    let hunt_run = seen
        .repo
        .active_steps()?
        .into_iter()
        .find(|(_, a)| *a == Action::Hunt)
        .context("missing active hunt")?
        .0;
    let hunt_target = seen.repo.inspect(hunt_run, false)?["run"]["target"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let prove_path = if hunt_target == "third.py" {
        "other.py"
    } else {
        "third.py"
    };
    seen.repo
        .write("UPDATE line SET after_ms = 0 WHERE kind = 'approval'", [])?;
    report(
        seen.repo,
        "queued check",
        Some(prove_path),
        Some("assert True".into()),
    )?;
    seen.wake()?;
    idle::until("in-flight merge", || {
        seen.switches.merges.load(Ordering::Relaxed) == 1
    })?;
    idle::until("prove queued", || {
        seen.repo
            .active_steps()
            .is_ok_and(|steps| steps.iter().any(|(_, a)| *a == Action::Prove))
    })?;
    if turns > 1 {
        idle::until("check-1.lock held", || {
            fs::File::open(lock1)
                .ok()
                .and_then(|f| Lease::of(f).ok())
                .is_some_and(|l| l.is_none())
        })?;
    }
    let prove_run = seen
        .repo
        .active_steps()?
        .into_iter()
        .find(|(_, a)| *a == Action::Prove)
        .context("missing active prove")?
        .0;
    assert!(hunt_run > 0 && prove_run > 0);
    Ok((prove_run, hunt_run))
}

fn drive_old_overlap(
    seen: &Loop<'_>,
    stub: &StubState,
    lock1: &Path,
    turns: usize,
) -> Result<(u64, u64, u64)> {
    let (prove_run, hunt_run) = wait_for_overlap_active(seen, stub, lock1, turns)?;
    symbiote_service::take_over(seen.home, seen.repo)?;
    seen.until("stopped")?;
    idle::until("leave set stop", || seen.stop.load(Ordering::Acquire))?;
    assert!(seen.stop.load(Ordering::Acquire));
    idle::until("prove exited turn wait", || {
        seen.repo
            .leaving()
            .is_ok_and(|left| !left.contains(&prove_run))
    })?;
    assert_eq!(RELOAD_CHECKS.load(Ordering::SeqCst), 0);
    if turns > 1 {
        assert!(Lease::of(fs::File::open(lock1)?)?.is_some());
    }
    stub.release_turn1.store(true, Ordering::Release);
    seen.switches.holds_merge.store(false, Ordering::Relaxed);
    idle::until("old loop left", || {
        seen.repo.leaving().is_ok_and(|left| left.is_empty())
    })?;
    Ok((
        prove_run,
        hunt_run,
        seen.switches.merges.load(Ordering::Relaxed),
    ))
}

fn switched_stops_overlap() -> Result<()> {
    let (dir, home) = (tempdir()?, tempdir()?);
    let (connected, merge_run) = prepare_overlap_repo(dir.path(), home.path())?;
    let repo = Arc::new(connected.repo.clone());
    let (check_home, held0) = lock_check_slot_zero()?;
    let turns = symbiote_engine::check_turns()?;
    let lock1 = check_home.join("check-1.lock");
    let hunts_limit = repo.hunts_today()? + 1;
    with_reload_stub(false, |api, stub| {
        let mut seen_runs = (0, 0, 0);
        run_reload_loop(
            stop!(),
            &repo,
            home.path(),
            &api,
            hunts_limit,
            |sw| {
                sw.holds_merge.store(true, Ordering::Relaxed);
                sw.revision.store(1, Ordering::Relaxed);
                sw.is_reachable.store(true, Ordering::Relaxed);
            },
            |seen| {
                seen_runs = drive_old_overlap(seen, stub, &lock1, turns)?;
                Ok(())
            },
        )?;
        let (prove_run, hunt_run, old_merges) = seen_runs;
        assert_eq!(old_merges, 1);
        verify_overlap_saved(&repo, home.path(), (merge_run, prove_run, hunt_run), stub)?;
        drop(held0);
        stub.in_replacement.store(true, Ordering::Release);
        run_reload_loop(
            stop!(),
            &repo,
            home.path(),
            &api,
            hunts_limit,
            |sw| {
                sw.revision.store(1, Ordering::Relaxed);
                sw.is_reachable.store(true, Ordering::Relaxed);
            },
            |next| {
                idle::until("hunt completed at turn 2", || {
                    repo.inspect(hunt_run, false)
                        .is_ok_and(|run| run["outcome"] == "no_finding")
                })?;
                assert_eq!(next.switches.merges.load(Ordering::Relaxed), 0);
                Ok(())
            },
        )?;
        assert_eq!(stub.new_turn1.load(Ordering::SeqCst), 0);
        assert_eq!(stub.new_turn2.load(Ordering::SeqCst), 1);
        assert!(stub.saw_noted.load(Ordering::Acquire));
        Ok(())
    })?;
    let _ = fs::remove_dir_all(&check_home);
    Ok(())
}

fn switched_stops_transport_error() -> Result<()> {
    use symbiote_providers::sandbox::Local;

    let case = sample(Runtime::Python);
    let (dir, home) = (tempdir()?, tempdir()?);
    let repo = Arc::new(init(dir.path(), case)?);
    let plan = repo.plan(repo.discover(Some(Runtime::Python))?, Runtime::Python)?;
    Local(&ReloadMachine, || false).prepare(&plan, &repo.snapshot(&plan)?)?;
    let limit = r#"{"BOUNDLESS_API_KEY":{"requests_at_once":2}}"#;
    fs::write(home.path().join("budget.json"), limit)?;
    RELOAD_SEQ.fetch_add(1, Ordering::SeqCst);
    let check_home = ReloadMachine.check_home()?;
    let _ = fs::remove_dir_all(&check_home);
    fs::create_dir(&check_home)?;
    let out = with_reload_stub(true, |api, stub| {
        let mut hunt_run = 0;
        run_reload_loop(
            stop!(),
            &repo,
            home.path(),
            &api,
            1,
            |_| {},
            |seen| {
                idle::until("hunt turn 1 open", || {
                    stub.turn1_started.load(Ordering::Acquire)
                })?;
                hunt_run = repo
                    .active_steps()?
                    .into_iter()
                    .find(|(_, a)| *a == Action::Hunt)
                    .context("missing active hunt")?
                    .0;
                symbiote_service::take_over(home.path(), &repo)?;
                seen.until("stopped")?;
                idle::until("leave set stop", || seen.stop.load(Ordering::Acquire))?;
                assert!(seen.stop.load(Ordering::Acquire));
                stub.release_turn1.store(true, Ordering::Release);
                idle::until("old loop left", || {
                    repo.leaving().is_ok_and(|left| left.is_empty())
                })
            },
        )?;
        assert_eq!(stub.old_turn1.load(Ordering::SeqCst), 1);
        assert_eq!(stub.old_turn2.load(Ordering::SeqCst), 0);
        let talk = repo.read::<Value>(
            "SELECT record FROM talk WHERE run = ?1 AND who = 'hunt'",
            [hunt_run],
        )?;
        assert_eq!(talk.len(), 1, "talk lost on transport error after stop");
        let tried = talk[0]["tried"].as_array().context("missing tried")?;
        assert!(tried.is_empty(), "model handed over after stop: {tried:?}");
        assert!(talk[0]["instead_of"].is_null());
        assert!(talk[0]["model"].is_string());
        let sql = "SELECT json_array(cut_offs, after_ms) FROM next WHERE run = ?1";
        assert_eq!(repo.read::<[u64; 2]>(sql, [hunt_run])?, [[0, 0]]);
        Ok(())
    });
    let _ = fs::remove_dir_all(&check_home);
    out
}

pub(super) fn switched_stops_model() -> Result<()> {
    switched_stops_overlap().context("overlap")?;
    switched_stops_transport_error().context("transport error after stop")
}

pub(super) fn seats_beside_held_checks() -> Result<()> {
    if symbiote_engine::check_turns()? < 3 {
        eprintln!("SKIPPED seats beside held checks: needs 3 check turns");
        return Ok(());
    }
    let home = WIDE_ROOM.check_home()?;
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home)?;
    WIDE_LIMIT.store(12_800 * 1024 * 1024, Ordering::SeqCst);
    let case = sample(Runtime::Python);
    let dir = tempdir()?;
    let repo = Arc::new(init(dir.path(), case)?);
    let extra = ["f2.py", "f3.py", "f4.py", "f5.py", "f6.py"];
    for name in extra {
        add(&repo, name, case.source)?;
    }
    for (idx, path) in [case.path, "f2.py", "f3.py"].into_iter().enumerate() {
        let probe = format!("{}\ntag = {idx}\n", case.probe);
        report(&repo, &format!("bug {idx}"), Some(path), Some(probe))?;
    }
    let result = attached_with::<true>(stop!(), &repo, true, 3, false, |seen| {
        seen.until("sandbox_unavailable")?;
        let budget = r#"{"BOUNDLESS_API_KEY":{"requests_at_once":3}}"#;
        fs::write(seen.home.join("budget.json"), budget)?;
        seen.switches.three.store(true, Ordering::Relaxed);
        seen.switches.holds_proof.store(true, Ordering::Relaxed);
        seen.switches.is_held.store(true, Ordering::Relaxed);
        seen.switches.is_down.store(false, Ordering::Relaxed);
        seen.wake()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let active = repo.active_steps()?;
            let proves = active.iter().filter(|(_, a)| *a == Action::Prove).count();
            let hunts = active.iter().filter(|(_, a)| *a == Action::Hunt).count();
            if proves == 3 && hunts == 3 {
                assert_eq!(active.len(), 6);
                assert_eq!(WIDE_LIMIT.load(Ordering::SeqCst), 4_608 * 1024 * 1024);
                return Ok(());
            }
            std::thread::sleep(POLL);
        }
        let active = repo.active_steps()?;
        bail!("expected 3 proves and 3 hunts, got {active:?}")
    });
    let _ = fs::remove_dir_all(&home);
    result
}
