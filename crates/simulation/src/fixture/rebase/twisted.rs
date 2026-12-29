use super::*;
use symbiote_core::Observation;
use symbiote_engine::Meter;

const OTHER_WORDS: &str = "upper bound: Expected: 9 | Received: 12, in other words";

pub(super) fn reply(twist: &mut Option<Twist>, reply: Reply, meter: &mut Meter) -> Reply {
    match (*twist, reply) {
        (Some(Twist::Late), Reply::Verify { probes, .. }) => {
            *twist = None;
            meter.checks.iter_mut().for_each(|check| check.code = 124);
            Reply::Verify {
                checks: false,
                probes,
            }
        }
        (Some(Twist::Dirty), reply @ Reply::Verify { .. }) => {
            meter.differential_pass = true;
            let last = meter.checks.iter_mut().rfind(|c| c.phase == "check");
            last.expect("a suite without a check").code = 1;
            reply
        }
        (Some(Twist::Reworded), Reply::Prove(probes)) => {
            Reply::Prove(probes.map(|_| Observation::Assertion(OTHER_WORDS.into())))
        }
        (Some(Twist::Past), Reply::Prove(probes)) => {
            Reply::Prove(probes.map(|_| Observation::Other))
        }
        (_, reply) => reply,
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    let lives = [
        (Twist::Late, "landed", 1, 2),
        (Twist::Dirty, "landed", 0, 2),
        (Twist::Reworded, "landed", 0, 1),
        (Twist::Past, "stale", 0, 0),
    ];
    abreast(&lives, |&(twist, end, errors, verified)| {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
        advance(&repo, case, Change::Overlap)?;
        let mut host = MemHost {
            main: repo.base()?.head,
            ..Default::default()
        };
        let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
        probe.twist = Some(twist);
        if twist == Twist::Dirty {
            for _ in 0..SETTLE_STEPS_MAX {
                let step = deliver(&repo, id, &mut host, &mut probe)?;
                assert!(step["pending"].is_object(), "blamed for main: {step}");
            }
            assert_eq!((probe.verify_calls, host.merges), (1, 0));
            probe.twist = None;
            advance(&repo, case, Change::Disjoint)?;
            host.main = repo.base()?.head;
        }
        if twist == Twist::Past {
            host.branch_running = true;
            for _ in 0..SETTLE_STEPS_MAX {
                let step = deliver(&repo, id, &mut host, &mut probe)?;
                assert!(step["pending"].is_object(), "ended too early: {step}");
            }
            host.branch_running = false;
        }
        let settled = follow(&repo, id, &mut host, &mut probe)?;
        assert_eq!(settled, (end.to_owned(), errors), "{twist:?}");
        assert_eq!(probe.verify_calls, verified, "{twist:?}");
        assert_eq!(host.merges, u32::from(end == "landed"), "{twist:?}");
        if end == "stale" {
            reopened::check_reopened(&repo, id)?;
            assert!(host.branch.is_none(), "left a branch behind");
        }
        Ok(())
    })
    .map(drop)
}
