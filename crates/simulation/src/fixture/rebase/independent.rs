use super::*;
use symbiote_providers::catalog::QWEN;

pub(super) fn replay(case: Sample) -> Result<()> {
    for seat in [None, Some(0), Some(1)] {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
        let run = repo.inspect(id, false)?;
        let mut stages = run["stages"].as_array().into_iter().flatten();
        let review = stages.rfind(|stage| stage["action"] == "review");
        let votes = &review.context("missing review")?["meter"]["calls"];
        let finder = seat.map_or(Some(QWEN), |seat: usize| votes[seat]["model"].as_str());
        let finder = finder.context("missing voter")?;
        repo.write(
            "UPDATE line SET body = json_set(body, '$.finder', ?1) WHERE kind = 'bug'",
            [finder],
        )?;
        advance(&repo, case, Change::Overlap)?;
        let mut host = MemHost {
            main: repo.base()?.head,
            ..Default::default()
        };
        let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
        let (settled, errors) = follow(&repo, id, &mut host, &mut probe)?;
        let end = if seat.is_some() { "stale" } else { "landed" };
        assert_eq!((settled.as_str(), errors), (end, 0), "{finder} reviewed");
        assert_eq!(host.merges, u32::from(seat.is_none()));
        let is_kept_out = probe.excluded.iter().any(|model| model == finder);
        assert_eq!(is_kept_out, seat.is_none(), "asked its finder to review");
    }
    Ok(())
}
