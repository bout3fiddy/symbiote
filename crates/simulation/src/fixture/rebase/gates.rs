use super::*;

pub(super) fn replay(case: Sample) -> Result<()> {
    beside_main(case)?;
    for merged in [false, true] {
        for failures in [1, 2] {
            flaky(case, merged, failures)?;
        }
    }
    Ok(())
}

fn flaky(case: Sample, merged: bool, failures: u32) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    for _ in 0..if merged { 2 } else { 1 } {
        repo.accept_with(id, || Ok(&mut host), None)?;
    }
    assert_eq!(host.merges, u32::from(merged));
    host.failures = failures;
    let again = repo.accept_with(id, || Ok(&mut host), None)?;
    assert_eq!(again["rerun"], true);
    assert!(again["pending"].is_object());
    let mut last = again;
    for _ in 0..SETTLE_STEPS_MAX {
        if last.get("outcome").is_some() {
            break;
        }
        last = repo.accept_with(id, || Ok(&mut host), None)?;
    }
    let landed = merged || failures == 1;
    assert_eq!(last["outcome"], if landed { "landed" } else { "rejected" });
    assert_eq!(host.merges, u32::from(landed));
    assert_eq!(host.reruns, failures);
    let gate = if failures == 1 { "passed" } else { "failed" };
    assert_eq!(last["delivery"]["gate"], gate);
    if merged && failures > 1 {
        resumes(&repo, id, &mut host)?;
    }
    if !landed {
        let told = Some("browser: focus lost");
        assert_eq!(repo.state()?.proven[0].last_failure.as_deref(), told);
        let trace = repo.inspect(id, false)?;
        let last = trace["stages"].as_array().and_then(|stages| stages.last());
        assert_eq!(
            last.map(|stage| &stage["meter"]["summary"]),
            Some(&json!(told))
        );
    }
    Ok(())
}

fn resumes(repo: &Repo, id: u64, host: &mut MemHost) -> Result<()> {
    assert_eq!(repo.state()?.suspended, Some(id));
    let writes = (host.merges, host.reruns, host.deletes);
    host.failures = 1;
    assert_eq!(repo.resume(|| Ok(&mut *host))?, None);
    host.failures = 0;
    host.main_running = true;
    assert_eq!(repo.resume(|| Ok(&mut *host))?, None);
    assert_eq!(
        repo.state()?.suspended,
        Some(id),
        "resumed before main passed"
    );
    host.main_running = false;
    assert_eq!(repo.resume(|| Ok(&mut *host))?, Some(id));
    assert_eq!(repo.state()?.suspended, None);
    let again = repo.resume(|| -> Result<&mut MemHost> { anyhow::bail!("asked GitHub again") })?;
    assert_eq!(again, None);
    assert_eq!((host.merges, host.reruns, host.deletes), writes);
    Ok(())
}

fn beside_main(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let mut host = MemHost {
        main: repo.base()?.head,
        main_running: true,
        ..Default::default()
    };
    for _ in 0..2 {
        let step = repo.accept_with(id, || Ok(&mut host), None)?;
        assert!(step["pending"]["phase"]["checking"].is_string());
        assert!(host.branch.is_some(), "waited for main before publishing");
        assert_eq!(host.merges, 0, "merged before main passed");
    }
    host.main_running = false;
    repo.accept_with(id, || Ok(&mut host), None)?;
    assert_eq!(host.merges, 1);
    Ok(())
}
