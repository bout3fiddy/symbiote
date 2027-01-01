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
        (Some(Twist::Guard), reply @ Reply::Verify { .. }) => {
            meter.guards.insert(1, "failed".into());
            reply
        }
        (Some(Twist::Dirty | Twist::Once), reply @ Reply::Verify { .. }) => {
            twist.take_if(|way| *way == Twist::Once);
            meter.differential_pass = true;
            let last = meter.checks.iter_mut().rfind(|c| c.phase == "check");
            last.expect("a suite without a check").code = 1;
            reply
        }
        (Some(Twist::Reworded), Reply::Prove(probes)) => {
            Reply::Prove(probes.map(|_| Observation::Assertion(OTHER_WORDS.into())))
        }
        (Some(Twist::Long(tag)), Reply::Prove(probes)) => {
            let text = format!("{}{tag}", "x".repeat(1050));
            Reply::Prove(probes.map(|_| Observation::Assertion(text.clone())))
        }
        (Some(Twist::Past), Reply::Prove(probes)) => {
            Reply::Prove(probes.map(|_| Observation::Other))
        }
        (_, reply) => reply,
    }
}

pub(super) fn replay(case: Sample) -> Result<()> {
    abreast(&[true, false], |&moves| own_fault(case, moves))?;
    let lives = [
        (Twist::Late, "landed", 1, 2),
        (Twist::Dirty, "landed", 0, 3),
        (Twist::Dirty, "stale", 0, 2),
        (Twist::Once, "landed", 0, 2),
        (Twist::Guard, "rejected", 0, 1),
        (Twist::Reworded, "landed", 0, 1),
        (Twist::Past, "stale", 0, 0),
    ];
    abreast(&lives, |&(twist, end, errors, verified)| {
        let dir = tempdir()?;
        let (repo, id) = gates::survivor(dir.path(), case, false)?;
        advance(&repo, case, Change::Overlap)?;
        let mut host = MemHost {
            main: repo.base()?.head,
            ..Default::default()
        };
        let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
        probe.twist = Some(twist);
        if matches!(twist, Twist::Dirty | Twist::Past) {
            host.branch_running = twist == Twist::Past;
            for _ in 0..SETTLE_STEPS_MAX {
                let step = deliver(&repo, id, &mut host, &mut probe)?;
                assert!(step["pending"].is_object(), "blamed for main: {step}");
            }
            assert_eq!(host.merges, 0);
        }
        if twist == Twist::Dirty && end == "stale" {
            assert_eq!(repo.write(lost::SENT, [id])?, 1);
            assert!(!repo.is_recheck_due(ANY_TIME));
        } else if twist == Twist::Dirty {
            assert_eq!(probe.verify_calls, 2);
            probe.twist = None;
            advance(&repo, case, Change::Disjoint)?;
            host.main = repo.base()?.head;
        }
        host.branch_running = twist == Twist::Guard;
        let settled = follow(&repo, id, &mut host, &mut probe)?;
        assert_eq!(settled, (end.to_owned(), errors), "{twist:?}");
        assert_eq!(probe.verify_calls, verified, "{twist:?}");
        if twist == Twist::Reworded {
            assert_eq!(probe.dispatches, 3, "changed proof needs one review");
            assert_eq!(probe.inner.model.reviews, 2);
        }
        assert_eq!(host.merges, u32::from(end == "landed"), "{twist:?}");
        if twist == Twist::Past {
            assert_eq!(probe.dispatches, 2);
        }
        if end != "landed" {
            reopened::check_reopened(&repo, id)?;
            assert!(host.branch.is_none(), "left a branch behind");
        }
        check_twist_telemetry(&repo, id, twist, end)
    })
    .map(drop)
}

fn check_twist_telemetry(repo: &Repo, id: u64, twist: Twist, end: &str) -> Result<()> {
    let expected = if end == "landed" { &[id][..] } else { &[][..] };
    check_merge_seen(repo, expected, false)?;
    let causes = review_again(repo)?;
    if twist != Twist::Reworded {
        assert!(causes.is_empty(), "{twist:?}: {causes:?}");
        return Ok(());
    }
    assert_eq!(causes.len(), 1);
    assert_eq!(causes[0].0, id);
    let why = &causes[0].2;
    assert_eq!(why["split"], false);
    assert_eq!(why["overlap"], true);
    assert_eq!(why["truncated"], false);
    assert_eq!(why["lead"][1], OTHER_WORDS);
    assert_ne!(why["lead"][0], OTHER_WORDS);
    assert!(why["lead"][0].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(why["members"], json!([]));
    Ok(())
}

fn own_fault(case: Sample, moves: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = gates::survivor(dir.path(), case, false)?;
    advance(&repo, case, Change::Clash)?;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..2 {
        repo.accept(id, || Ok(&mut host))?;
    }
    for _ in 0..2 {
        let fix = repo.take_recheck(ANY_TIME, false, &|_| false);
        fix.context("missing recheck")?.run(&repo, &mut probe)??;
    }
    assert_eq!(probe.verify_calls, 1);
    if moves {
        advance(&repo, case, Change::Disjoint)?;
        host.main = repo.base()?.head;
    }
    let settled = finish_split(&repo, id, &mut host, &mut probe)?;
    assert_eq!(settled["outcome"], "rejected");
    assert_eq!(probe.verify_calls, 1);
    assert_eq!(host.merges, 0);
    let note = settled["delivery"]["note"]
        .as_str()
        .context("missing note")?;
    assert!(note.contains("preserve twenty"), "{note}");
    reopened::check_reopened(&repo, id)
}
