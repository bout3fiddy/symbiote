use super::hunt::{Crew, at_once, drafted, files, found, nothing, one, work};
use super::intent::{GUIDE, TEXT, commit, listed, quarters, start};
use super::told::symbiote;
use super::*;
use symbiote_core::bug::NANO_USD_MAX;
use symbiote_engine::line::Progress;

const WHY: &str = "The limit itself has to go.";
const PATCH: &str = r#"\"approved_patch\":"#;

pub(super) fn replay() -> Result<()> {
    for kind in [Kind::Approval, Kind::Fix] {
        fix(kind).with_context(|| format!("a refused {kind:?}"))?;
    }
    read_again()?;
    overtaken()?;
    nine_times()?;
    last_round()?;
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
    if kind == Kind::Fix {
        let forgotten = "UPDATE stage SET record = json_remove(record, '$.meter.summary')";
        assert!(repo.write(forgotten, [])? > 0);
    }
    let (outcome, crew) = work(&repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    assert_eq!(
        told(&crew, "repair", WHY),
        [true; 2],
        "the same patch again"
    );
    assert_eq!(told(&crew, "repair", PATCH), [false; 2]);
    assert_eq!(told(&crew, "review", WHY), [true; 2], "no reviewer knows");
    Ok(())
}

fn told(crew: &Crew<'_>, step: &str, words: &str) -> Vec<bool> {
    assert!(!words.is_empty());
    let calls = crew.asked.iter().filter(|call| call.step == step);
    calls.map(|call| call.messages.contains(words)).collect()
}

fn read_again() -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), Kind::Fix)?;
    refuse(&repo, row, WHY, false)?;
    at_once(&repo)?;
    let (_, crew) = work(&repo, &[], "incomplete")?;
    let (mut newest, mut drafts) = (String::new(), vec![]);
    for call in &crew.asked {
        if call.step == "repair" {
            newest = format!(r#"\"{}\""#, drafted(&call.messages));
            continue;
        }
        assert_eq!(call.step, "review");
        assert!(call.messages.contains(&newest), "a vote on a patch unseen");
        drafts.push(newest.clone());
    }
    drafts.dedup();
    assert!(drafts.len() > 1, "nobody read a second draft");
    Ok(())
}

fn overtaken() -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), Kind::Fix)?;
    refuse(&repo, row, WHY, false)?;
    let by_a_check = "UPDATE run SET record = json_remove(record, '$.delivery.note')
        WHERE record ->> '$.delivery.note' = ?1";
    assert_eq!(repo.write(by_a_check, [WHY])?, 1);
    at_once(&repo)?;
    let (outcome, crew) = work(&repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    assert_eq!(told(&crew, "repair", PATCH), [true], "the patch is gone");
    assert_eq!(told(&crew, "review", WHY), [false; 2]);
    Ok(())
}

fn nine_times() -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), Kind::Fix)?;
    refuse(&repo, row, WHY, false)?;
    let first = repo.last_run()?;
    let mut run = repo.inspect(first, true)?;
    let reason = |nr: u64| format!("Reason {nr}.");
    for nr in 2..=9 {
        run["run"]["id"] = json!(first + nr - 1);
        run["delivery"]["note"] = json!(reason(nr));
        let after = &mut run["evidence"]["candidate"]["edit"]["edits"][0]["after"];
        assert!(after.is_string());
        *after = json!(format!("Math.max.bind(null, {nr})"));
        keep(&repo, &run)?;
    }
    at_once(&repo)?;
    let (outcome, crew) = work(&repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    let drafts = told(&crew, "repair", &reason(9));
    assert_eq!(drafts, [true; 2], "the very first patch again");
    Ok(())
}

fn last_round() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunts = vec![found("upper bound", sample(Runtime::Bun).probe)];
    for _ in 0..2 {
        assert_eq!(work(&repo, &hunts, "incomplete")?.0, Outcome::Rejected);
        hunts.clear();
        at_once(&repo)?;
    }
    for (spent, state, end) in [
        (0, "waiting", json!(null)),
        (NANO_USD_MAX, "done", json!("rejected")),
    ] {
        assert_eq!(work(&repo, &[], "supported")?.0, Outcome::Ready);
        let bill = "UPDATE stage SET record = json_set(record, '$.meter.estimated_nano_usd', ?1)
            WHERE run = ?2 AND record ->> '$.action' = 'prove'";
        assert_eq!(repo.write(bill, [spent, repo.last_run()?])?, 1);
        let fix = last(&repo, Kind::Fix)?.id.to_string();
        let answer = symbiote(&repo, &["refuse", &fix, "--because", WHY])?;
        assert_eq!(answer["row"]["outcome"], "ready");
        assert_eq!(
            (&answer["bug"]["state"], &answer["bug"]["outcome"]),
            (&json!(state), &end)
        );
        at_once(&repo)?;
    }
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
