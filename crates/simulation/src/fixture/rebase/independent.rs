use super::*;
use symbiote_core::model_family;
use symbiote_providers::catalog::QWEN;

pub(super) fn replay(case: Sample) -> Result<()> {
    let lives = Vec::from_iter(0..=2);
    abreast(&lives, |&kin| {
        let dir = tempdir()?;
        let repo = init(dir.path(), case)?;
        let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
        let run = repo.inspect(id, false)?;
        let stages = run["stages"].as_array().context("missing stages")?;
        let last = |action: &str| {
            let stage = stages.iter().rfind(|stage| stage["action"] == action);
            Ok::<_, anyhow::Error>(&stage.context("missing stage")?["meter"])
        };
        let family = |vote: &Value| vote["model"].as_str().map(model_family).map(str::to_owned);
        let writer = family(last("repair")?);
        let votes = last("review")?["calls"].as_array().context("no votes")?;
        let (own, others): (Vec<_>, Vec<_>) = votes.iter().partition(|vote| family(vote) == writer);
        assert_eq!((own.len(), others.len()), (1, 1), "the writer has one seat");
        let voters = [&own[0]["model"], &others[0]["model"]].map(Value::as_str);
        let finder = [Some(QWEN), voters[0], voters[1]][kin];
        let finder = finder.context("missing model")?;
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
        let end = if kin == 2 { "stale" } else { "landed" };
        assert_eq!(
            (settled.as_str(), errors),
            (end, 0),
            "{finder} had a hand in it"
        );
        assert_eq!(host.merges, u32::from(kin < 2));
        let is_told = probe.excluded.iter().any(|model| model == finder);
        assert_eq!(is_told, kin < 2, "asked without naming its finder");
        Ok(())
    })
    .map(drop)
}
