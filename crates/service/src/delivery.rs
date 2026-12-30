use super::batch::TICK_SECS;
use super::*;
use std::thread::{JoinHandle, Scope, ScopedJoinHandle};
use symbiote_core::schedule::DELIVERY_STEPS_MAX;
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

pub(super) type Courier<'scope> = Option<(u64, ScopedJoinHandle<'scope, Result<Value>>)>;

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

impl<H: Host> Service<'_, H> {
    pub(super) fn poll_delivery(
        &self,
        watch: &mut Watch<H::Access>,
        is_alone: bool,
    ) -> Result<bool> {
        for nr in 0..DELIVERY_STEPS_MAX {
            watch.drain_signals(&self.switching)?;
            if self.stopped() || watch.sending.is_some() {
                break;
            }
            let Some(due) = self.next_delivery(watch)? else {
                break;
            };
            assert!(nr == 0 || !self.settings.once);
            let mut access = std::mem::take(&mut watch.access);
            let answer = std::thread::scope(|scope| -> Result<_> {
                let (sender, receiver) = std::sync::mpsc::sync_channel(1);
                let access = &mut access;
                let job = scope.spawn(move || {
                    self.attempt(due, || {
                        let client = access.open(self);
                        if is_alone && matches!(client, Ok(Some(_))) {
                            let _ = sender.send(());
                        }
                        (client, access.is_refused())
                    })
                });
                let wait = Duration::from_secs(TICK_SECS);
                loop {
                    use std::sync::mpsc::RecvTimeoutError::{Disconnected, Timeout};
                    match receiver.recv_timeout(wait) {
                        Ok(()) => self.mark("delivery", 0)?,
                        Err(Disconnected) => break,
                        Err(Timeout) => watch.drain_signals(&self.switching)?,
                    }
                    if self.switching.load(Ordering::Relaxed) {
                        assert!(watch.held.insert(due.0, None).is_none());
                        watch.sending = Some(due.0);
                        self.leave(watch)?;
                        assert!(matches!(watch.held.remove(&due.0), Some(None)));
                        watch.sending = None;
                        break;
                    }
                }
                Ok(job.join().unwrap_or_else(|_| panic!("the delivery broke")))
            })?;
            watch.access = access;
            self.delivered(watch, due.0, answer)?;
            if !matches!(watch.access, Login::In(..)) || self.settings.once {
                break;
            }
        }
        Ok(!self.repo.deliveries()?.is_empty())
    }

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

    pub(super) fn send<'scope>(
        &'scope self,
        scope: &'scope Scope<'scope, '_>,
        watch: &mut Watch<H::Access>,
    ) -> Result<Courier<'scope>> {
        assert!(watch.sending.is_none());
        let Some((id, now_ms)) = self.next_delivery(watch)? else {
            return Ok(None);
        };
        assert!(id > 0);
        let client = watch.access.open(self);
        let open = (client, watch.access.is_refused());
        let before = watch.held.insert(id, None);
        assert!(before.is_none(), "run {id} is handed out twice");
        watch.sending = Some(id);
        let job = scope.spawn(move || self.attempt((id, now_ms), || open));
        Ok(Some((id, job)))
    }

    pub(super) fn collect(
        &self,
        watch: &mut Watch<H::Access>,
        courier: &mut Courier<'_>,
    ) -> Result<bool> {
        let Some((id, job)) = courier.take_if(|(_, job)| job.is_finished()) else {
            return Ok(false);
        };
        let answer = job.join().unwrap_or_else(|_| panic!("the delivery broke"));
        assert_eq!(watch.sending.take(), Some(id));
        let out = watch.held.remove(&id);
        assert!(matches!(out, Some(None)));
        assert!(courier.is_none());
        self.delivered(watch, id, answer)?;
        Ok(true)
    }

    fn delivered(
        &self,
        watch: &mut Watch<H::Access>,
        id: u64,
        answer: Result<Value>,
    ) -> Result<()> {
        assert!(!watch.is_out(&id));
        let error = match answer {
            Ok(answer) => {
                self.host.report(answer);
                return Ok(());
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
            return Ok(());
        }
        watch.recover(self.repo)?;
        let is_github = format!("{error:#}").contains("GitHub");
        let event = ["review_attention", "github_attention"][usize::from(is_github)];
        self.mark(event, 0)?;
        if self.settings.once {
            return Err(error);
        }
        Ok(())
    }

    fn attempt(
        &self,
        (id, now_ms): (u64, u64),
        open: impl FnOnce() -> (Result<Option<<H::Access as SignIn>::Remote>>, bool),
    ) -> Result<Value> {
        assert!(id > 0);
        self.repo.upstream_current()?;
        let (mut is_out, mut is_refused) = (false, false);
        let mut result = self.repo.accept_with(id, now_ms, || {
            let (client, refused) = open();
            (is_out, is_refused) = (matches!(client, Ok(None)), refused);
            client
        });
        if let Err(error) = &result
            && error.is::<symbiote_providers::github::BranchRule>()
        {
            self.repo.manual_delivery(id)?;
            result = Ok(json!({"event":"manual_delivery","id":id,"message":error.to_string()}));
        }
        let event = match &result {
            _ if is_refused => "github_attention",
            Ok(_) if is_out => "github_login_pending",
            Ok(_) => "delivery",
            Err(_) => "review_attention",
        };
        if is_out && result.is_ok() {
            result = Ok(json!({"event":event,"id":id}));
        }
        assert!(!event.is_empty());
        notice::reviewed(self.repo, id, event)?;
        result
    }

    pub(super) fn sync_remote_head(&self, access: &mut Login<H::Access>) -> Result<()> {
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
        if head? != self.repo.base()?.head {
            self.repo.refresh()?;
        }
        assert!(!access.is_refused());
        Ok(())
    }
}
