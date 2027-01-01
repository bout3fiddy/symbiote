use super::{Access, Attach, Ordering, STOP, connect, describe, preview, report};
use anyhow::{Result, ensure};
use serde_json::Value;
use symbiote_engine::advisory::AdvisorySource;
use symbiote_engine::{Event, LEASE_WAIT, Lease, Repo, Workers, storage_home};
use symbiote_providers::budget::Pace;
use symbiote_providers::machine::Machine;
use symbiote_providers::{factory, github};
use symbiote_service::{Host, Settings, notify};

struct Live {
    json: bool,
    lease: Lease,
}

impl Host for Live {
    type Access = github::Access;
    const MACHINE: &'static dyn Machine = factory::MACHINE;

    fn access(&self) -> Self::Access {
        github::Access::default()
    }

    fn pace(&self) -> Result<Pace> {
        factory::pace()
    }

    fn workers<'a>(&self, pace: &'a Pace) -> Result<impl Workers + 'a> {
        factory::workers(pace, stopped)
    }

    fn settle_due(&self, due: Vec<symbiote_core::request::Sent>) -> Result<bool> {
        assert!(!due.is_empty());
        assert!(due.iter().all(|sent| sent.id > 0));
        factory::settle_due(due, stopped)
    }

    fn tidy(&self, project: &str) -> Result<()> {
        assert!(!project.contains('\0'));
        assert!(project.starts_with('/'));
        factory::tidy(project)
    }

    fn advisories(&self) -> impl AdvisorySource + Send + 'static {
        let source = factory::advisory_source();
        assert!(!source.name().is_empty());
        source
    }

    fn show(&self, event: Event) {
        describe(event, self.json);
    }

    fn report(&self, value: Value) {
        assert!(value.is_object());
        report(value, self.json);
    }

    fn leave(&self) -> Result<()> {
        self.lease.end()?;
        STOP.store(true, Ordering::Release);
        assert!(stopped());
        Ok(())
    }
}

fn stopped() -> bool {
    STOP.load(Ordering::Acquire)
}

pub(super) fn run(args: Attach, json: bool) -> Result<()> {
    let access = if args.dry_run {
        Access::Preview
    } else {
        Access::Attach
    };
    let connection = connect(&args.project.path, access)?;
    let repo = &connection.repo;
    if args.dry_run {
        return preview(repo, args.runtime, json);
    }
    let automatic = repo.automatic()?;
    ensure!(
        automatic || !args.github,
        "set automatic in the GitHub policy, or leave out --github to queue the fixes"
    );
    ensure!(
        !(automatic && args.auto_land),
        "configured GitHub delivery conflicts with local landing"
    );
    let home = storage_home()?;
    if args.take_over {
        assert!(!args.once && !args.dry_run);
        symbiote_service::take_over(&home, repo)?;
    }
    let lease = repo.lease(LEASE_WAIT)?;
    assert!(repo.running()?);
    assert!(args.hunts_per_day > 0);
    assert!(args.usd_per_day.is_none_or(f64::is_finite));
    assert!(args.usd_per_day.is_none_or(|usd| usd > 0.0));
    let settings = Settings {
        home,
        runtime: args.runtime,
        hunts_per_day: args.hunts_per_day,
        usd_per_day: args.usd_per_day,
        interval_secs: args.interval,
        once: args.once,
        auto_land: args.auto_land,
        stop: stopped,
    };
    wake_on_stop(&settings, repo)?;
    end_on_panic();
    let live = Live { json, lease };
    symbiote_service::run(repo, &settings, &live)
}

fn end_on_panic() {
    let told = std::panic::take_hook();
    let main = std::thread::current().id();
    std::panic::set_hook(Box::new(move |panic| {
        told(panic);
        if std::thread::current().id() == main {
            std::process::exit(101);
        }
    }));
}

fn wake_on_stop(settings: &Settings, repo: &Repo) -> Result<()> {
    let (home, repo) = (settings.home.clone(), Repo::open(&repo.root)?);
    assert!(!stopped());
    ctrlc::set_handler(move || {
        STOP.store(true, Ordering::Release);
        let _ = notify(&home, &repo);
    })?;
    Ok(())
}
