use super::hunt::{Crew, at_once, files, found, nothing, one, work};
use super::intent::{GUIDE, TEXT, commit, listed, quarters, start};
use super::*;
use symbiote_engine::line::Progress;

const WHY: &str = "The limit itself has to go.";

pub(super) fn replay() -> Result<()> {
    for kind in [Kind::Approval, Kind::Fix] {
        fix(kind).with_context(|| format!("a refused {kind:?}"))?;
    }
    for (kind, is_merged) in [(Kind::Proof, false), (Kind::Bug, false), (Kind::Bug, true)] {
        bug(kind, is_merged).with_context(|| format!("a refused {kind:?}, {is_merged}"))?;
    }
    merged()?;
    searched()?;
    promised()
}

fn ready(root: &Path, kind: Kind) -> Result<(Repo, u64)> {
    let repo = one(root)?;
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    assert_eq!(work(&repo, &[hunt], "supported")?.0, Outcome::Ready);
    let row = last(&repo, kind)?.id;
    let shown = &repo.inbox(9)?["items"][0]["row"];
    assert_eq!(*shown, last(&repo, Kind::Approval)?.id);
    assert!(refuse(&repo, row, " ", false).is_err(), "no reason given");
    assert!(refuse(&repo, row, WHY, true).is_err(), "it has no source");
    Ok((repo, row))
}

fn last(repo: &Repo, kind: Kind) -> Result<Row> {
    listed(repo, kind)?.pop().context("no such row")
}

fn blamed(repo: &Repo) -> Result<[u64; 4]> {
    let jobs = ["hunt", "judge", "repair", "review"].map(|job| quarters(repo, job));
    let [hunt, judge, repair, review] = jobs;
    Ok([hunt?[0], judge?[0], repair?[0], review?[0]])
}

fn fix(kind: Kind) -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), kind)?;
    refuse(&repo, row, WHY, false)?;
    assert!(repo.approvals()?.is_empty(), "still waits to be merged");
    assert_eq!(
        last(&repo, Kind::Approval)?.outcome,
        Some(Outcome::Rejected)
    );
    assert_eq!(last(&repo, Kind::Bug)?.state, Progress::Waiting);
    let [hunt, judge, repair, review] = blamed(&repo)?;
    assert_eq!([hunt, judge, repair], [0, 0, 4]);
    assert!(review >= 4, "whoever approved it was right");
    let again = refuse(&repo, row, WHY, false);
    assert!(again.is_err(), "refused a fix that is gone");
    at_once(&repo)?;
    let (outcome, crew) = work(&repo, &[], "supported")?;
    let writer = crew.asked.iter().find(|call| call.step == "repair");
    let told = &writer.context("nobody writes another fix")?.messages;
    assert!(told.contains(WHY), "{told}");
    assert_eq!(outcome, Outcome::Ready);
    Ok(())
}

fn bug(kind: Kind, is_merged: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), kind)?;
    if is_merged {
        let run = last(&repo, Kind::Bug)?.run.context("no run")?;
        assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    }
    refuse(&repo, row, WHY, false)?;
    let [hunt, judge, repair, review] = blamed(&repo)?;
    assert_eq!(hunt, 4);
    if !is_merged {
        let ended = [Kind::Bug, Kind::Approval].map(|kind| last(&repo, kind));
        for row in ended {
            assert_eq!(row?.outcome, Some(Outcome::Declined));
        }
        assert_eq!(repair, 4);
        assert!(judge >= 4 && review >= 4, "whoever approved it was right");
    }
    let reason = format!(r#"\"reason\":\"{WHY}\""#);
    for _ in 0..8 {
        at_once(&repo)?;
        let (_, crew) = hunt::work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
        if let Some(told) = crew.asked.iter().find(|call| call.step == "hunt") {
            assert!(told.messages.contains(&reason), "{}", told.messages);
            return Ok(());
        }
    }
    bail!("nobody hunts any more")
}

fn merged() -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), Kind::Fix)?;
    let bug = last(&repo, Kind::Bug)?;
    let run = bug.run.context("no run")?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    assert_eq!(blamed(&repo)?, [0; 4]);
    let older = "UPDATE line SET outcome = ?2 WHERE id = ?1";
    assert_eq!(repo.write(older, (row, "regression"))?, 1);
    let other = refuse(&repo, row, WHY, false);
    assert!(other.is_err(), "took back a fix for a draft before it");
    assert_eq!(repo.write(older, (row, "ready"))?, 1);
    let again = refuse(&repo, row, WHY, false)?;
    assert_eq!((again.state, &*again.words), (Progress::Waiting, WHY));
    assert_eq!(again.bug()?.undo.as_ref().map(|undo| &*undo.why), Some(WHY));
    let [hunt, judge, repair, review] = blamed(&repo)?;
    assert_eq!([hunt, judge, repair], [0, 0, 4]);
    assert!(review >= 4, "whoever approved it was right");
    Ok(())
}

fn searched() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let place = files(&repo)?;
    let ended = refuse(&repo, place.id, WHY, false)?;
    assert_eq!(ended.outcome, Some(Outcome::Stale));
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.steps(), ["find"], "nobody searches again");
    assert!(files(&repo)?.id > place.id);
    let document = last(&repo, Kind::Project)?.id;
    assert!(refuse(&repo, document, WHY, false).is_err());
    Ok(())
}

fn promised() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    for step in ["read", "derive", "find"] {
        assert_eq!(work(&repo, &[], "")?.1.steps(), [step]);
    }
    let row = last(&repo, Kind::Behaviour)?.id;
    let ended = refuse(&repo, row, WHY, false)?;
    assert_eq!(ended.outcome, Some(Outcome::Declined));
    for kind in [Kind::Invariant, Kind::Files] {
        assert_eq!(last(&repo, kind)?.outcome, Some(Outcome::Stale));
    }
    assert_eq!(quarters(&repo, "read")?, [4, 0, 0]);
    commit(&repo, GUIDE, Some(&format!("{TEXT}\nIt is said anew.\n")))?;
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.steps(), ["read"]);
    assert!(crew.asked[0].messages.contains(WHY), "nobody is told why");
    Ok(())
}
