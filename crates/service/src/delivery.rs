use super::batch::TICK_SECS;
use super::*;
use std::thread::JoinHandle;
use symbiote_core::accept::Phase;
use symbiote_core::schedule::{DELIVERY_STEPS_MAX, advance_delivery};
use symbiote_core::{Reply, Step};
use symbiote_engine::acceptance::Remote;
use symbiote_engine::{Plan, Sheet, Snapshot};
use symbiote_providers::check_sandbox;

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

#[derive(Default)]
pub(super) enum Login<S: SignIn> {
    #[default]
    New,
    Waiting(JoinHandle<(S, Result<S::Remote>)>),
    In(S, S::Remote),
    Out(S),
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
            Self::In(access, _) | Self::Out(access) | Self::Refused(access, _) => {
                sign_in(access, service)
            }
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
            Err(_) => {
                let revision = access.revision().ok();
                Self::Refused(access, revision)
            }
        };
        assert_eq!(self.is_refused(), result.is_err());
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

struct Rebaser<'a, H>(&'a Service<'a, H>, Option<&'a Pace>);

impl<H: Host> Workers for Rebaser<'_, H> {
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let Self(service, shared) = self;
        if matches!(step, Step::Prove(_) | Step::Verify(_)) {
            return check_sandbox(&mut service.host.sandbox(), step, plan, snapshot, sheet);
        }
        assert!(matches!(step, Step::Review(_)));
        if let Some(pace) = shared {
            let mut team = service.host.workers(pace)?;
            return team.execute(step, plan, snapshot, sheet);
        }
        let pace = Pace::acquire_in(&service.settings.home, None)?;
        let mut team = service.host.workers(&pace)?;
        let reply = team.execute(step, plan, snapshot, sheet)?;
        pace.finish()?;
        Ok(reply)
    }
}

impl<H: Host> Service<'_, H> {
    pub(super) fn poll_delivery(
        &self,
        watch: &mut Watch<H::Access>,
        pace: Option<&Pace>,
    ) -> Result<bool> {
        let once = self.settings.once;
        for index in 0..DELIVERY_STEPS_MAX {
            let state = self.repo.state()?;
            let landing = state.landing.first().filter(|_| index == 0);
            let Some(job) = landing.or(state.delivery.as_ref()) else {
                break;
            };
            if index == 0
                && !once
                && let Some((check, at)) = watch.last_delivery_check
                && check.defer(job.id, at.elapsed().as_secs())
            {
                return Ok(true);
            }
            assert!(job.id > 0);
            assert!(job.id <= state.sequence);
            assert!(!once || index == 0);
            let result = self.attempt(job.id, &mut watch.access, pace);
            let updated = self.repo.state()?;
            let next = updated.deliveries().next();
            watch.last_delivery_check =
                next.map(|next| (DeliveryCheck::record(next.id, &result), Instant::now()));
            match result {
                Ok(answer) => self.host.report(answer),
                Err(error) => {
                    if !watch.access.is_refused() {
                        watch.access.renew();
                    }
                    eprintln!("Could not deliver run {}: {error:#}", job.id);
                    let is_github = format!("{error:#}").contains("GitHub");
                    self.mark(
                        ["review_attention", "github_attention"][usize::from(is_github)],
                        0,
                    )?;
                    if once {
                        return Err(error);
                    }
                    break;
                }
            }
            let Some(next) = &updated.delivery else {
                break;
            };
            if once || self.stopped() {
                break;
            }
            let preparing = next.phase == Phase::Preparing;
            if !advance_delivery(job.id, next.id, preparing, next.base() != job.base()) {
                break;
            }
            assert!(next.id != job.id || preparing);
            assert!(next.id != job.id || next.base() != job.base());
        }
        Ok(self.repo.state()?.deliveries().next().is_some())
    }

    fn attempt(
        &self,
        id: u64,
        access: &mut Login<H::Access>,
        pace: Option<&Pace>,
    ) -> Result<Value> {
        assert!(id > 0);
        let result = access.open(self).and_then(|client| {
            if let Some(client) = client {
                if pace.is_none() {
                    self.mark("delivery", 0)?;
                }
                let mut rebaser = Rebaser(self, pace);
                return self.repo.accept_with(id, || Ok(client), Some(&mut rebaser));
            }
            let event = if access.is_refused() {
                "github_attention"
            } else {
                "github_login_pending"
            };
            Ok(json!({"event":event,"id":id}))
        });
        let event = match &result {
            Ok(answer) => answer["event"].as_str().unwrap_or("delivery"),
            Err(_) if access.is_refused() => "github_attention",
            Err(_) => "review_attention",
        };
        assert!(!event.is_empty());
        notice::reviewed(self.repo, id, event)?;
        result
    }

    pub(super) fn resume_delivery(&self, access: &mut Login<H::Access>) -> Result<()> {
        let Some(client) = access.open(self)? else {
            return Ok(());
        };
        assert!(!access.is_refused());
        let answer = self.repo.resume(|| Ok(client));
        if answer.is_err() {
            access.renew();
        }
        if let Some(id) = answer? {
            assert!(id > 0);
            self.host
                .report(json!({"event":"delivery_resumed","id":id}));
        }
        Ok(())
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
        if head.is_err() {
            access.renew();
        }
        if head? != self.repo.base()?.head {
            self.repo.refresh()?;
        }
        assert!(!access.is_refused());
        Ok(())
    }
}
