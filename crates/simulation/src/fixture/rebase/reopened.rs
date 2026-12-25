use super::*;

pub(super) fn red_main(repo: &Repo, id: u64, case: Sample) -> Result<()> {
    let mut host = MemHost {
        main: repo.base()?.head,
        red: true,
        ..Default::default()
    };
    let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
    host.denied = true;
    for _ in 0..SETTLE_STEPS_MAX {
        repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)), Some(&mut idle))?;
    }
    let held = repo.deliveries()?.pop().context("lost a waiting fix")?;
    let held = json!(held.approval()?);
    assert_eq!(held["base"], host.main);
    assert_eq!(held["tries"], 0, "blamed for a broken main");
    assert_eq!(host.rerun.as_ref(), Some(&host.main), "left main red");
    assert_eq!((idle.dispatches, host.published.len()), (0, 1));
    fs::write(
        repo.root.join("other.test.ts"),
        "import { test, expect } from 'bun:test'\n\
        test('pre-existing failure', () => expect(2).toBe(2))\n",
    )?;
    repo.git(&["add", "other.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "clean suite"])?;
    host.main = repo.base()?.head;
    host.red = false;
    let probe = settle(repo, id, case, &mut host)?;
    assert_eq!(probe.inner.model.reviews, 2);
    Ok(())
}

pub(super) fn settle(
    repo: &Repo,
    id: u64,
    case: Sample,
    host: &mut MemHost,
) -> Result<RebaseProbe> {
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..SETTLE_STEPS_MAX {
        let step = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut *host)), Some(&mut probe))?;
        if step["outcome"] == "landed" {
            assert_eq!(probe.verify_calls, 1);
            assert_eq!(probe.verify_fast, Some(true));
            assert_eq!(host.merges, 1);
            assert!(repo.deliveries()?.is_empty());
            return Ok(probe);
        }
        assert!(step["pending"].is_object(), "waiting fix was lost: {step}");
    }
    bail!("waiting fix never landed")
}

pub(super) fn check_reopened(repo: &Repo, id: u64) -> Result<()> {
    assert!(repo.deliveries()?.is_empty());
    let run = repo.inspect(id, false)?;
    let bugs = open_bugs(repo, true)?;
    let mut bugs = bugs.iter().map(|bug| bug.id);
    assert!(
        bugs.any(|bug| run["run"]["bug"] == bug),
        "proven bug was lost"
    );
    Ok(())
}
