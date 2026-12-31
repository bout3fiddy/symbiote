use super::*;
use std::thread::JoinHandle;
use symbiote_engine::acceptance::{Paused, Remote};
use symbiote_engine::now_ms;
use symbiote_providers::github::RetryAt;

const LOGIN_POLLS_MAX: usize = 5;
const LOGIN_POLL_MS: u64 = 50;
const LOGIN_DONE: &[u8] = b"auth";

const _: () = {
    assert!(LOGIN_POLLS_MAX > 0);
    assert!(LOGIN_POLL_MS > 0);
    assert!(LOGIN_POLLS_MAX as u64 * LOGIN_POLL_MS < TICK_SECS * 1000);
    assert!(LOGIN_DONE.len() == WORK.len());
    assert!(LOGIN_DONE[0] != WORK[0]);
};

pub(super) type Courier<'a, S> =
    std::thread::ScopedJoinHandle<'a, (Login<S>, Result<Option<Value>>)>;
pub(super) type Launch<'a, S> = Box<dyn Fn((u64, Option<u64>), Login<S>) -> Courier<'a, S> + 'a>;

#[derive(Default)]
pub(super) enum Login<S: SignIn> {
    #[default]
    New,
    Waiting(JoinHandle<(S, Result<S::Remote>)>),
    In(S, S::Remote),
    Out(S),
    Later(S, Instant),
    Refused(S, Option<u64>),
}

impl<S: SignIn> Login<S> {
    pub(super) fn renew(&mut self) {
        *self = match std::mem::take(self) {
            Self::In(access, _) | Self::Refused(access, _) => Self::Out(access),
            other => other,
        };
        assert!(!self.is_refused());
    }

    fn is_refused(&self) -> bool {
        matches!(self, Self::Refused(..))
    }

    fn open(&mut self, service: &Service<'_, impl Host<Access = S>>) -> Result<Option<S::Remote>> {
        if let Self::In(_, client) = self {
            return Ok(Some(client.clone()));
        }
        if let Self::Later(_, until) = self
            && Instant::now() < *until
        {
            return Ok(None);
        }
        if let Self::Refused(access, refused) = self {
            let revision = access.revision().ok();
            if revision.is_none() || revision == *refused {
                return Ok(None);
            }
            self.renew();
        }
        assert!(!self.is_refused());
        let task = match std::mem::take(self) {
            Self::Waiting(task) => task,
            Self::New => sign_in(service.host.access(), service),
            Self::In(access, _)
            | Self::Out(access)
            | Self::Refused(access, _)
            | Self::Later(access, _) => sign_in(access, service),
        };
        let is_patient = service.settings.once;
        for _ in 0..LOGIN_POLLS_MAX {
            if is_patient || task.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(LOGIN_POLL_MS));
        }
        if !is_patient && !task.is_finished() {
            *self = Self::Waiting(task);
            return Ok(None);
        }
        let ended = task.join();
        let (access, result) = ended.map_err(|_| anyhow::anyhow!("GitHub login stopped"))?;
        *self = match &result {
            Ok(client) => Self::In(access, client.clone()),
            Err(error) => match error.downcast_ref::<RetryAt>() {
                Some(retry) => Self::Later(access, retry.0),
                None => {
                    let revision = access.revision().ok();
                    Self::Refused(access, revision)
                }
            },
        };
        assert_eq!(matches!(self, Self::In(..)), result.is_ok());
        result.map(Some)
    }
}

fn sign_in<S: SignIn>(
    mut access: S,
    service: &Service<'_, impl Host>,
) -> JoinHandle<(S, Result<S::Remote>)> {
    let socket = notice::socket(&service.settings.home, service.repo);
    std::thread::spawn(move || {
        let result = access.open();
        let _ = notice::tell(&socket, LOGIN_DONE);
        (access, result)
    })
}

impl<S: SignIn> Watch<'_, S> {
    pub(super) fn dispatch(&mut self, id: u64, now_ms: Option<u64>) {
        assert!(self.courier.is_none() && self.sending.is_none());
        let before = self.held.insert(id, None);
        assert!(before.is_none(), "run {id} is handed out twice");
        self.sending = Some(id);
        let access = std::mem::take(&mut self.access);
        self.courier = Some((self.launch)((id, now_ms), access));
    }
}

impl<H: Host> Service<'_, H> {
    fn next_delivery(&self, watch: &mut Watch<H::Access>) -> Result<Option<(u64, u64)>> {
        if std::mem::take(&mut watch.is_woken) {
            self.repo.wake_deliveries()?;
        }
        let now_ms = now_ms()?;
        assert!(now_ms > 0);
        let due = self.repo.due_delivery(now_ms, &|run| watch.is_out(run))?;
        assert!(due.is_none_or(|id| !watch.is_out(&id)));
        Ok(due.map(|id| (id, now_ms)))
    }

    pub(super) fn send(&self, watch: &mut Watch<H::Access>) -> Result<bool> {
        if watch.sending.is_some() || self.stopped() {
            return Ok(watch.sending.is_some());
        }
        let Some((id, now_ms)) = self.next_delivery(watch)? else {
            return Ok(!self.repo.deliveries()?.is_empty());
        };
        watch.dispatch(id, Some(now_ms));
        Ok(true)
    }

    pub(super) fn collect(&self, watch: &mut Watch<H::Access>, wait: bool) -> Result<bool> {
        let Some(job) = watch.courier.take_if(|job| wait || job.is_finished()) else {
            return Ok(false);
        };
        let id = watch.sending.take().expect("a delivery");
        let out = watch.held.remove(&id);
        assert!(matches!(out, Some(None)));
        assert!(id > 0);
        let (access, answer) = job.join().unwrap_or_else(|_| panic!("the delivery broke"));
        watch.access = access;
        let observed = now_ms().and_then(|now| watch.lane.observe(self.repo, now));
        if observed.is_err() {
            eprintln!("Could not record delivery time");
        }
        assert!(!watch.is_out(&id));
        let error = match answer {
            Ok(answer) => {
                if let Some(answer) = answer {
                    self.host.report(answer);
                }
                return Ok(true);
            }
            Err(error) if error.is::<symbiote_engine::Unavailable>() => return Err(error),
            Err(error) => error,
        };
        let is_paused = error.is::<Paused>();
        if !watch.access.is_refused() && !is_paused {
            watch.access.renew();
        }
        assert!(is_paused || !matches!(watch.access, Login::In(..)));
        eprintln!("Could not deliver run {id}: {error:#}");
        if watch.words.is_some() {
            return Ok(true);
        }
        watch.recover(self.repo)?;
        let is_github = format!("{error:#}").contains("GitHub");
        let event = ["review_attention", "github_attention"][usize::from(is_github)];
        self.mark(event, 0)?;
        if self.settings.once {
            return Err(error);
        }
        Ok(true)
    }

    pub(super) fn attempt(
        &self,
        (id, now_ms): (u64, Option<u64>),
        access: &mut Login<H::Access>,
    ) -> Result<Option<Value>> {
        let repo = self.repo;
        assert!(id > 0);
        let Some(now_ms) = now_ms else {
            assert!(self.settings.auto_land);
            let landed = repo
                .land_run(id)
                .inspect_err(|error| eprintln!("Left the fix in the queue: {error:#}"));
            return Ok(landed.ok().map(|run| json!({"event":"landed","run":run})));
        };
        repo.upstream_current()?;
        let mut is_out = false;
        let mut result = repo.accept_with(id, now_ms, || {
            let client = access.open(self);
            is_out = matches!(client, Ok(None));
            anyhow::ensure!(!is_out || !access.is_refused(), "GitHub login refused");
            client
        });
        if let Err(error) = &result
            && error.is::<symbiote_providers::github::BranchRule>()
        {
            repo.manual_delivery(id)?;
            result = Ok(json!({"event":"manual_delivery","id":id,"message":error.to_string()}));
        }
        let event = match &result {
            _ if access.is_refused() => "github_attention",
            Ok(_) if is_out => "github_login_pending",
            Ok(_) => "delivery",
            Err(_) => "review_attention",
        };
        if is_out && result.is_ok() {
            result = Ok(json!({"event":event,"id":id}));
        }
        assert!(!event.is_empty());
        notice::reviewed(repo, id, event)?;
        result.map(Some)
    }

    pub(super) fn sync_remote_head(&self, watch: &mut Watch<H::Access>) -> Result<()> {
        let access = &mut watch.access;
        if !self.repo.automatic()? {
            return self.repo.refresh();
        }
        let policy = self.repo.github_policy()?;
        assert!(!policy.branch.is_empty());
        let Some(mut client) = access.open(self)? else {
            return Ok(());
        };
        let head = client.current(&policy);
        if head.as_ref().is_err_and(|error| !error.is::<Paused>()) {
            access.renew();
        }
        let head = head?;
        if head != self.repo.base()?.head {
            self.repo.refresh()?;
        }
        assert!(!access.is_refused());
        let result = self.repo.watch_main(&mut client, &policy, &head);
        if let Err(error) = &result
            && !watch.checks_unavailable
        {
            self.host.report(json!({
                "event":"main_checks_unavailable", "message":format!("{error:#}")
            }));
        }
        watch.checks_unavailable = result.is_err();
        Ok(())
    }
}
