use super::*;

pub(super) const USD: f64 = 0.125;
pub(super) const CUT_OFFS: u32 = 3;

pub(super) fn replay(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let original = repo.inspect(id, false)?;
    let initial_cost = cost(&repo)?;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(case, Verdict::Interrupted)?;
    let mut step = || repo.accept_with(id, || Ok(&mut host), Some(&mut probe));
    for _ in 0..2 {
        step()?;
    }
    for _ in 0..CUT_OFFS {
        assert!(step().is_err(), "an unknown review counted");
    }
    let closed = step()?;
    assert_eq!(closed["outcome"], "stale", "waits for ever");
    assert_eq!(step()?, closed, "a closed fix was reviewed again");
    assert_eq!(
        probe.dispatches,
        2 + CUT_OFFS,
        "a finished step was repeated"
    );
    assert_eq!(probe.verify_fast, Some(true));
    assert_eq!(probe.inner.model.reviews, 2 * CUT_OFFS as usize);
    let stopped = repo.inspect(id, false)?;
    assert_eq!(stopped["stages"], original["stages"]);
    check_history(&stopped)?;
    let charged = cost(&repo)?;
    let paid = charged - initial_cost;
    assert!((paid - USD * f64::from(CUT_OFFS)).abs() < 1e-12);
    assert_eq!(host.merges, 0);
    assert!(host.branch.is_none());
    reopened::check_reopened(&repo, id)
}

fn cost(repo: &Repo) -> Result<f64> {
    repo.report(1)?["north_star"]["total_usd"]
        .as_f64()
        .context("missing total spend")
}

fn check_history(trace: &Value) -> Result<()> {
    let history = trace["prior_attempts"]
        .as_array()
        .context("missing attempts")?;
    assert_eq!(history.len(), 2 + CUT_OFFS as usize);
    assert_eq!(history[0]["action"], "prove");
    assert_eq!(history[0]["result"], "reproduced");
    assert_eq!(history[1]["action"], "verify");
    assert_eq!(history[1]["result"], "passed");
    for review in &history[2..] {
        assert_eq!(review["action"], "review");
        assert_eq!(review["result"], "error");
        let calls = review["meter"]["calls"].as_array();
        let calls = calls.context("missing calls")?;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["reported_usd"], USD);
        assert_eq!(calls[1]["reason"], "provider_failure");
    }
    Ok(())
}
