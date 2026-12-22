use super::*;

use symbiote_engine::BudgetStop;

pub(super) const USD: f64 = 0.125;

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
    let error = repo
        .accept_with(id, || Ok(&mut host), Some(&mut probe))
        .expect_err("review with unknown cost was accepted");
    assert!(BudgetStop::is_unknown(&error));
    assert_eq!(probe.dispatches, 3);
    assert_eq!(probe.verify_fast, Some(false));
    assert_eq!(probe.inner.model.reviews, 2);
    let stopped = repo.inspect(id, false)?;
    assert_eq!(stopped["stages"], original["stages"]);
    check_history(&stopped)?;
    let charged = cost(&repo)?;
    assert!((charged - initial_cost - USD).abs() < 1e-12);

    let retry = repo.accept_with(id, || Ok(&mut host), Some(&mut probe));
    assert!(retry.is_err(), "unreconciled review was retried");
    assert_eq!(probe.dispatches, 3);
    assert_eq!(repo.inspect(id, false)?, stopped);
    assert_eq!(cost(&repo)?, charged);
    assert_eq!(host.merges, 0);
    assert!(host.branch.is_none());
    assert!(host.candidate.is_empty());
    Ok(())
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
    assert_eq!(history.len(), 3);
    assert_eq!(history[0]["action"], "prove");
    assert_eq!(history[0]["result"], "reproduced");
    assert_eq!(history[1]["action"], "verify");
    assert_eq!(history[1]["result"], "passed");
    assert_eq!(history[2]["action"], "review");
    assert_eq!(history[2]["result"], "unknown");
    let calls = history[2]["meter"]["calls"]
        .as_array()
        .context("missing calls")?;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["reported_usd"], USD);
    assert_eq!(calls[1]["reason"], "provider_failure");
    Ok(())
}
