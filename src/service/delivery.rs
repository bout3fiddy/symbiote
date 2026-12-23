use super::*;
use symbiote_core::accept::Phase;
use symbiote_core::schedule::{DELIVERY_STEPS_MAX, advance_delivery};

const LOGIN_POLLS_MAX: usize = 5;
const LOGIN_POLL_MS: u64 = 50;

const _: () = {
    assert!(LOGIN_POLLS_MAX > 0);
    assert!(LOGIN_POLL_MS > 0);
    assert!(LOGIN_POLLS_MAX as u64 * LOGIN_POLL_MS < DELIVERY_WAIT_SECS * 1000);
};

#[derive(Default)]
pub(super) struct Login {
    pub(super) waiting: Option<JoinHandle<(Access, Result<Github>)>>,
    session: Option<Access>,
    client: Option<Github>,
    pub(super) paused: bool,
    paused_revision: Option<u64>,
}

impl Login {
    pub(super) fn invalidate(&mut self) {
        self.client = None;
    }

    pub(super) fn resume(&mut self) {
        self.paused = false;
        self.paused_revision = None;
        self.invalidate();
    }

    fn check(&self) {
        if self.waiting.is_some() {
            assert!(self.session.is_none());
            assert!(self.client.is_none());
            assert!(!self.paused);
        }
        if self.client.is_some() {
            assert!(self.session.is_some());
            assert!(!self.paused);
        }
        assert!(self.paused || self.paused_revision.is_none());
    }

    fn open(&mut self, repo: &Repo, once: bool) -> Result<Option<Github>> {
        self.check();
        if self.paused {
            let rev = symbiote_providers::github::revision().ok();
            if rev.is_some() && rev != self.paused_revision {
                self.resume();
            } else {
                return Ok(None);
            }
        }
        if let Some(client) = &self.client {
            return Ok(Some(client.clone()));
        }
        let task = if let Some(task) = self.waiting.take() {
            task
        } else {
            let path = socket(repo)?;
            let mut session = self.session.take().unwrap_or_default();
            std::thread::spawn(move || {
                let result = session.open();
                if let Ok(sender) = UnixDatagram::unbound() {
                    let _ = sender.set_nonblocking(true);
                    let _ = sender.send_to(b"auth", path);
                }
                (session, result)
            })
        };
        if !once && !task.is_finished() {
            for _ in 0..LOGIN_POLLS_MAX {
                std::thread::sleep(Duration::from_millis(LOGIN_POLL_MS));
                if task.is_finished() {
                    break;
                }
            }
        }
        if !once && !task.is_finished() {
            self.waiting = Some(task);
            self.check();
            return Ok(None);
        }
        let (session, result) = task
            .join()
            .map_err(|_| anyhow::anyhow!("GitHub login stopped"))?;
        self.session = Some(session);
        self.paused = result.is_err();
        self.paused_revision = self
            .paused
            .then(|| symbiote_providers::github::revision().ok())
            .flatten();
        if let Ok(ref gh) = result {
            self.client = Some(gh.clone());
        }
        self.check();
        result.map(Some)
    }
}

struct RebaseTeam<'a>(Option<&'a budget::Pace>);

impl symbiote_engine::Workers for RebaseTeam<'_> {
    fn execute(
        &mut self,
        step: &symbiote_core::Step,
        plan: &symbiote_engine::Plan,
        snapshot: &symbiote_engine::Snapshot,
        meter: &mut symbiote_engine::Meter,
    ) -> Result<symbiote_core::Reply> {
        if matches!(
            step,
            symbiote_core::Step::Baseline
                | symbiote_core::Step::Prove(_)
                | symbiote_core::Step::Verify(_)
        ) {
            return symbiote_providers::check_sandbox(
                &mut factory::sandbox(),
                step,
                plan,
                snapshot,
                meter,
            );
        }
        if let Some(pace) = self.0 {
            let mut team = factory::workers(pace, factory::Purpose::FollowUp, stopped)?;
            return team.execute(step, plan, snapshot, meter);
        }
        let pace = budget::Pace::inference()?;
        let mut team = factory::workers(&pace, factory::Purpose::FollowUp, stopped)?;
        let reply = team.execute(step, plan, snapshot, meter)?;
        pace.finish()?;
        Ok(reply)
    }
}

pub(super) fn poll_delivery(
    repo: &Repo,
    args: &Attach,
    json: bool,
    access: &mut Login,
    last_delivery_check: &mut Option<(DeliveryCheck, Instant)>,
    shared_pace: Option<&budget::Pace>,
) -> Result<(bool, bool)> {
    let mut had_error = false;
    if repo.unpark()?.is_some() {
        *last_delivery_check = None;
    }
    for index in 0..DELIVERY_STEPS_MAX {
        let state = repo.state()?;
        let Some(job) = &state.delivery else {
            *last_delivery_check = None;
            return Ok((false, false));
        };
        if index == 0
            && !args.once
            && let Some((check, at)) = *last_delivery_check
            && check.defer(job.id, at.elapsed().as_secs())
        {
            return Ok((true, matches!(check, DeliveryCheck::Failed(_))));
        }
        assert!(job.id > 0);
        assert!(job.id <= state.sequence);
        assert!(!args.once || index == 0);
        let result = attempt(repo, job.id, args.once, json, access, shared_pace);
        *last_delivery_check = Some((DeliveryCheck::record(job.id, &result), Instant::now()));
        match result {
            Ok(answer) => report(answer, json),
            Err(error) => {
                access.invalidate();
                eprintln!("Could not deliver run {}: {error:#}", job.id);
                let reason = if format!("{error:#}").contains("GitHub") {
                    "github_attention"
                } else {
                    "review_attention"
                };
                mark(repo, reason, 0, json)?;
                if args.once {
                    return Err(error);
                }
                had_error = true;
                break;
            }
        }
        let updated = repo.state()?;
        let Some(next) = &updated.delivery else {
            *last_delivery_check = None;
            break;
        };
        if args.once || stopped() || updated.suspended.is_some() {
            break;
        }
        let preparing = next.phase == Phase::Preparing;
        if !advance_delivery(job.id, next.id, preparing, next.base() != job.base()) {
            break;
        }
        assert!(next.id != job.id || preparing);
        assert!(next.id != job.id || next.base() != job.base());
    }
    if !had_error && !args.once && !stopped() {
        pre_rebase(repo, json, last_delivery_check, shared_pace)?;
    }
    Ok((repo.state()?.delivery.is_some(), had_error))
}

pub(super) fn resumed(repo: &Repo, once: bool, json: bool, access: &mut Login) -> Result<bool> {
    let Some(client) = access.open(repo, once)? else {
        return Ok(false);
    };
    assert!(!access.paused);
    let answer = repo.resume(|| Ok(client));
    if answer.is_err() {
        access.invalidate();
    }
    let Some(id) = answer? else {
        return Ok(false);
    };
    assert!(id > 0);
    report(json!({"event":"delivery_resumed","id":id}), json);
    Ok(true)
}

fn pre_rebase(
    repo: &Repo,
    json: bool,
    checked: &mut Option<(DeliveryCheck, Instant)>,
    shared_pace: Option<&budget::Pace>,
) -> Result<()> {
    let state = repo.state()?;
    let Some(active) = &state.delivery else {
        return Ok(());
    };
    if state.suspended.is_some() || state.queue.is_empty() {
        return Ok(());
    }
    if matches!(active.phase, Phase::Monitoring(_)) {
        assert_ne!(active.id, state.queue[0].id);
        ensure!(
            state.queue[0].phase == Phase::Preparing,
            "invalid waiting delivery"
        );
        if let Some(result) = repo.pre_rebase_next(&mut RebaseTeam(shared_pace))? {
            report(result, json);
            *checked = None;
        }
    }
    Ok(())
}

fn attempt(
    repo: &Repo,
    id: u64,
    once: bool,
    json: bool,
    access: &mut Login,
    shared_pace: Option<&budget::Pace>,
) -> Result<Value> {
    let result = access.open(repo, once).and_then(|client| {
        if let Some(client) = client {
            assert!(!access.paused);
            assert!(access.waiting.is_none());
            if shared_pace.is_none() {
                mark(repo, "delivery", 0, json)?;
            }
            let mut rebaser = RebaseTeam(shared_pace);
            return repo.accept_with(id, || Ok(client), Some(&mut rebaser));
        }
        assert!(access.paused || access.waiting.is_some());
        let event = if access.paused {
            "github_attention"
        } else {
            "github_login_pending"
        };
        Ok(json!({"event":event,"id":id}))
    });
    let event = match &result {
        Ok(v) => v["event"].as_str().unwrap_or("delivery"),
        Err(_) if access.paused => "github_attention",
        Err(_) => "review_attention",
    };
    let value = json!({"event":event,"id":id,"since_ms":now_ms()?});
    assert_eq!(value["id"], id);
    write_notice(repo, REVIEW, &value)?;
    result
}

pub(super) fn sync_remote_head(
    repo: &Repo,
    args: &Attach,
    access: &mut Login,
    etag: &mut Option<String>,
) -> Result<()> {
    let policy = repo.github_policy()?;
    let Some(client) = access.open(repo, args.once)? else {
        return Ok(());
    };
    assert!(!access.paused);
    assert!(access.waiting.is_none());
    let mut next = etag.clone();
    match client.branch_changed(&policy, &mut next) {
        Ok(Some(head)) if repo.base()?.head != head => repo.refresh()?,
        Ok(_) => {}
        Err(error) => {
            access.invalidate();
            return Err(error);
        }
    }
    *etag = next;
    Ok(())
}
