use super::*;
use symbiote_providers::catalog::TIE;

pub(super) fn replay(case: Sample) -> Result<()> {
    for is_reviewer in [false, true] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
        let run = repo.inspect(id, false)?;
        let mut stages = run["stages"].as_array().into_iter().flatten();
        let review = stages.rfind(|stage| stage["action"] == "review");
        let voter = &review.context("missing review")?["meter"]["calls"][0]["model"];
        let voter = voter.as_str().context("missing voter")?;
        let finder = if is_reviewer { voter } else { TIE };
        repo.write("UPDATE bug SET finder = ?1", [finder])?;
        advance(&repo, case, Change::Overlap)?;
        let mut host = MemHost {
            main: repo.base()?.head,
            ..Default::default()
        };
        let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
        let mut last = json!({});
        for _ in 0..SETTLE_STEPS_MAX {
            if last.get("outcome").is_some() {
                break;
            }
            last = repo.accept_with(id, || Ok(&mut host), Some(&mut probe))?;
        }
        let end = if is_reviewer { "stale" } else { "landed" };
        assert_eq!(last["outcome"], end, "{finder} found it and reviewed it");
        assert_eq!(host.merges, u32::from(!is_reviewer));
        let is_kept_out = probe.excluded.iter().any(|model| model == finder);
        assert_eq!(is_kept_out, !is_reviewer, "asked its finder to review");
    }
    Ok(())
}
