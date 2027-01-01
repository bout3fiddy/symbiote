use super::*;
use Turn::{Answer, Fail, Read};
use symbiote_core::dispatch::Fault::{
    self, Capacity, CheckpointTooLarge, ContextOverflow, Lost, RateLimited, Rejected,
    UnsupportedHistory,
};
use symbiote_engine::{BudgetStop, Sheet};
use symbiote_providers::{catalog::ERGO, model::Usage};

const LOST_NANO_USD: u64 = 7;

#[derive(Clone, Copy, Debug)]
enum Turn {
    Read,
    Fail(Fault),
    Answer,
}

#[derive(Default)]
struct Flaky {
    script: Vec<Turn>,
    asked: Vec<String>,
    pauses: Vec<u64>,
    lost: Option<Usage>,
}

pub(super) fn replay(repo: &Repo) -> Result<()> {
    for (bytes, deadline) in [(0, 45_000), (900_000, 135_000)] {
        let mut flow = symbiote_core::dispatch::Flow::new(bytes);
        assert!(!flow.stalled(0, deadline - 1));
        assert!(flow.stalled(0, deadline));
        assert_eq!(flow.first_ms, None);
        assert!(flow.stalled(1, deadline));
        assert_eq!(flow.first_ms, Some(deadline));
        assert_eq!(flow.until_ms, deadline);
    }
    let mut slow = symbiote_core::dispatch::Flow::new(0);
    assert!(!slow.stalled(1, 40_000));
    assert!(!slow.stalled(2, 80_000));
    assert_eq!(slow.first_ms, Some(40_000));
    assert!(!slow.stalled(2, 124_999));
    assert!(slow.stalled(2, 125_000));
    assert!(slow.stalled(3, 140_000));
    trickle();
    let found = repo.discover(Some(Runtime::Bun))?;
    let lens = Some(symbiote_core::Lens::Break);
    let plan = repo.plan_for_target(found, Runtime::Bun, "a.ts", lens, Some(ERGO))?;
    let snapshot = repo.snapshot(&plan)?;
    let busy = [Fail(RateLimited(3)), Fail(Capacity), Fail(RateLimited(3))];
    let old = [Read, Fail(UnsupportedHistory)];
    for (script, own, others, recorded, pauses) in [
        (&busy[..], 4, 0, 1, &[3, 2, 4][..]),
        (&[Fail(Lost); 2], 3, 0, 3, &[2, 4]),
        (&[Fail(Lost); 3], 3, 1, 4, &[2, 4]),
        (&[Fail(Rejected)], 1, 1, 2, &[]),
        (&[Fail(UnsupportedHistory)], 1, 1, 2, &[]),
        (&old, 3, 0, 2, &[]),
    ] {
        let (model, sheet, reply) = hunt(&plan, &snapshot, [script, &[Answer]].concat())?;
        assert_eq!(reply?, Reply::Hunt(None), "{script:?}");
        let is_own = |id: &&String| *id == ERGO;
        assert_eq!(model.asked.iter().filter(is_own).count(), own, "{script:?}");
        assert_eq!(model.asked.len(), own + others, "{script:?}");
        assert_eq!(model.pauses, pauses, "{script:?}");
        let calls = &sheet.meter.calls;
        assert_eq!(calls.len(), recorded, "{script:?}");
        let failed = calls.iter().filter(|call| call.reason.is_some());
        let spent: u64 = failed.filter_map(|call| call.estimated_nano_usd).sum();
        let lost = script.iter().filter(|turn| matches!(turn, Fail(Lost)));
        assert_eq!(spent, lost.count() as u64 * LOST_NANO_USD, "{script:?}");
        let handed = calls.iter().filter(|call| call.instead_of.is_some());
        assert_eq!(handed.count(), others, "{script:?}");
    }
    let (model, sheet, reply) = hunt(&plan, &snapshot, vec![Fail(RateLimited(901))])?;
    let paused = reply.err().context("went on without money")?;
    assert!(paused.is::<BudgetStop>());
    assert_eq!((model.asked.len(), sheet.meter.calls.len()), (1, 1));
    for fault in [ContextOverflow, CheckpointTooLarge] {
        let (model, sheet, reply) = hunt(&plan, &snapshot, vec![Fail(fault)])?;
        let error = reply.err().context("terminal fault succeeded")?;
        assert_eq!(error.downcast_ref::<Fault>(), Some(&fault));
        assert_eq!((model.asked.len(), sheet.meter.calls.len()), (1, 1));
        assert!(model.pauses.is_empty());
    }
    Ok(())
}

fn trickle() {
    let mut flow = symbiote_core::dispatch::Flow::new(0);
    let mut bytes = 0;
    for step in 1..24 {
        bytes += 1;
        assert!(!flow.stalled(bytes, step * 40_000));
    }
    assert_eq!(flow.first_ms, Some(40_000));
    assert!(!flow.stalled(bytes, 959_999));
    assert!(flow.stalled(bytes + 1, 960_000));
}

fn hunt(
    plan: &Plan,
    snapshot: &Snapshot,
    script: Vec<Turn>,
) -> Result<(Flaky, Sheet, Result<Reply>)> {
    let mut team = Team {
        model: Flaky {
            script,
            ..Flaky::default()
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let mut sheet = Sheet::default();
    let reply = team.execute(&Step::Hunt, plan, snapshot, &mut sheet);
    assert!(team.model.script.is_empty(), "never asked again");
    Ok((team.model, sheet, reply))
}

impl Model for Flaky {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        self.asked.push(input.profile.id.to_owned());
        let is_retry = self.asked.len() == 3;
        match self.script.remove(0) {
            Answer => model::scripted(input, |request| {
                let has_thoughts = request.to_string().contains("reasoning_content");
                assert!(!has_thoughts || !is_retry, "sent the refused history again");
                Ok(response(json!({"finding":null})))
            }),
            Read => model::scripted(input, |_| {
                Ok(thinking(response(json!({"command":"ls"})), "look first"))
            }),
            Fail(fault @ RateLimited(_)) => {
                Err(anyhow::Error::new(BudgetStop("HTTP 429")).context(fault))
            }
            Fail(fault) => {
                self.lost = (fault == Lost).then(|| Usage {
                    input_tokens: Some(9),
                    output_tokens: Some(0),
                    estimated_nano_usd: Some(LOST_NANO_USD),
                    ..Usage::default()
                });
                Err(anyhow::anyhow!("no answer").context(fault))
            }
        }
    }

    fn take_failure_usage(&mut self) -> Option<Usage> {
        self.lost.take()
    }

    fn pause(&mut self, secs: u64) -> Result<()> {
        self.pauses.push(secs);
        Ok(())
    }
}
