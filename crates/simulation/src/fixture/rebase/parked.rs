use super::*;

pub(super) fn same_revision(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let tools = tempdir()?;
    let tool = tools.path().join("tool");
    let repo = init(dir.path(), case)?;
    fs::write(
        repo.root.join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::write(
        repo.root.join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
        import { clampToMaximum } from './range'\n\
        test('equal', () => expect(clampToMaximum(5, 5)).toBe(5))\n",
    )?;
    fs::write(
        repo.root.join("other.test.ts"),
        format!(
            "import {{ existsSync }} from 'node:fs'\n\
            import {{ test, expect }} from 'bun:test'\n\
            test('needs a tool', () => expect(existsSync({:?})).toBe(true))\n",
            tool.display().to_string()
        ),
    )?;
    repo.git(&["add", "package.json", "range.test.ts", "other.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "need a tool"])?;
    let mut local = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = local.round(&mut script(case)?)?;
    let run = run.context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    crate::delivery::preflight(&repo)?;
    let id = run.ticket.id;
    let commit = run.ticket.proposal.context("missing proposal")?.commit;
    check_parked(&repo, id)?;
    assert!(repo.unpark()?.is_none(), "retried on a failing baseline");

    fs::write(tool, "")?;
    let mut state = repo.state()?;
    state.baseline_cache.clear();
    repo.save(&state)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let probe = land(&repo, id, case, &mut host)?;
    assert_eq!(probe.inner.model.reviews, 0);
    assert_eq!(host.main, commit);
    Ok(())
}

pub(super) fn red_main(repo: &Repo, id: u64, case: Sample) -> Result<()> {
    let mut host = MemHost {
        main: repo.base()?.head,
        red: true,
        ..Default::default()
    };
    let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
    let held = repo.accept_with(id, || Ok(&mut host), Some(&mut idle))?;
    assert_eq!(held["gate"], "failed");
    assert_ne!(held["pending"]["base"], host.main);
    assert_eq!(idle.dispatches, 0, "rebuilt on a broken main");
    assert!(host.branch.is_none());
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

fn land(repo: &Repo, id: u64, case: Sample, host: &mut MemHost) -> Result<RebaseProbe> {
    assert_eq!(repo.unpark()?, Some(id));
    assert!(repo.unpark()?.is_none(), "queued twice");
    settle(repo, id, case, host)
}

fn settle(repo: &Repo, id: u64, case: Sample, host: &mut MemHost) -> Result<RebaseProbe> {
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..SETTLE_STEPS_MAX {
        let step = repo.accept_with(id, || Ok(&mut *host), Some(&mut probe))?;
        if step["outcome"] == "landed" {
            assert_eq!(probe.verify_calls, 1);
            assert_eq!(probe.verify_fast, Some(true));
            assert_eq!(host.merges, 1);
            assert!(repo.state()?.delivery.is_none());
            return Ok(probe);
        }
        assert!(step["pending"].is_object(), "parked fix was lost: {step}");
    }
    bail!("parked fix never landed")
}

fn check_parked(repo: &Repo, id: u64) -> Result<()> {
    let state = repo.state()?;
    assert!(state.delivery.is_none());
    assert!(state.queue.is_empty());
    let report = repo.report(1)?;
    assert_eq!(report["parked"], json!([id]));
    assert!(
        report["attention"]
            .as_array()
            .is_some_and(|codes| codes.iter().any(|code| code == "fix_parked"))
    );
    assert_eq!(repo.inspect(id, false)?["outcome"], "ready");
    Ok(())
}

pub(super) fn check_reopened(repo: &Repo, id: u64) -> Result<()> {
    let state = repo.state()?;
    assert!(state.delivery.is_none());
    let bug = state
        .proven
        .iter()
        .find(|bug| bug.id == id)
        .context("proven bug was lost")?;
    assert_eq!(bug.attempts, 4);
    assert!(bug.last_failure.is_some());
    Ok(())
}
