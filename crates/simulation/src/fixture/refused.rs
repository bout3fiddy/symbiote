use super::hunt::{Call, Crew, at_once, drafted, files, found, nothing, one, work};
use super::intent::{GUIDE, TEXT, commit, listed, quarters, start};
use super::told::symbiote;
use super::*;
use symbiote_core::pace::DAY_MS;
use symbiote_core::{Severity, bug::NANO_USD_MAX};
use symbiote_engine::line::{AGENT, Progress, Told};
use symbiote_providers::catalog::ERGO;

const WHY: &str = "The limit itself has to go.";
const PATCH: &str = r#"\"approved_patch\":"#;
const FLAW: &str = "A number below zero has to come back as zero";
const FLAWED: &str = "import { test, expect } from 'bun:test'\n\
    import { clampToMaximum } from './range'\n\
    test('floor', () => expect(clampToMaximum(-5, 9)).toBe(0))\n";
const FLAWLESS: &str = "--- a/range.ts\n+++ b/range.ts\n@@ -1 +1 @@\n\
    -export const clampToMaximum = (n: number, limit: number) => Math.min(n, limit)\n\
    +export const clampToMaximum = (n: number, limit: number) => \
    Math.max(0, Math.min(n, limit))\n";

pub(super) fn replay() -> Result<()> {
    parts(&[
        || fix(Kind::Approval).context("a refused approval"),
        || fix(Kind::Fix).context("a refused fix"),
        read_again,
        overtaken,
        nine_times,
        last_round,
        || spent(Severity::Medium).context("a bug refused to the end"),
        || spent(Severity::High).context("a serious bug refused"),
        interrupted_refusals,
        approved_resets_refusals,
        || bug(Kind::Proof, false).context("a refused proof"),
        || bug(Kind::Bug, false).context("a refused bug"),
        || bug(Kind::Bug, true).context("a refused bug whose fix is merged"),
        merged,
        untried,
        searched,
        most_often,
        as_told,
        promised,
    ])
}

fn as_told() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let (_, crew) = work(&repo, &[hunt], "supported")?;
    let writer = crew.asked.iter().find(|call| call.step == "repair");
    let rules = &writer.context("no writer")?.messages;
    let limit = |words: &str| -> Result<usize> {
        let (_, rest) = rules.split_once(words).context("no limit told")?;
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
        Ok(digits.context("no number")?.parse()?)
    };
    let added = limit("grow by more than ")?;
    let deleted = limit("shrinks by more than ")?;
    let source = |lines| "export {}\n".to_owned() + &"export const copy = 1\n".repeat(lines);
    let before = source(deleted + 1);
    commit(&repo, "big.ts", Some(&before))?;
    let found = repo.discover(None)?;
    let plan = repo.plan_for_target(found, Runtime::Bun, "big.ts", None, None)?;
    let snapshot = repo.snapshot(&plan)?;
    for (lines, is_taken) in [
        (1, true),
        (0, false),
        (deleted + 1 + added, true),
        (deleted + 2 + added, false),
    ] {
        let mut edit = whole(
            snapshot.path(),
            edits(&[["big.ts", &before, &source(lines)]]),
        )?;
        edit.parts = vec![
            symbiote_core::pile::Part {
                pieces: vec![0],
                test: None,
                invariant: None,
            };
            2
        ];
        let why = snapshot.try_patched(&plan, &edit).err();
        assert_eq!(why.is_none(), is_taken, "{lines} lines, {why:?}");
    }
    Ok(())
}

fn most_often() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    let tests = ["a", "b", "c", "d", "e"].map(|name| format!("tests/{name}.test.ts"));
    for test in &tests {
        commit(&repo, test, Some("export {}\n"))?;
    }
    let refusals = ["d", "a c e", "c b", "e", "b", "e"];
    for (id, names) in (1..).zip(refusals) {
        let named = tests.iter().filter(|test| names.contains(&test[6..7]));
        let mut stage = standings::stage("review", "rejected", &[(ERGO, Some("rejected"), 1)]);
        stage["meter"]["summary"] = json!(named.cloned().collect::<Vec<_>>().join("\n"));
        standings::record(&repo, id, 0, Outcome::Rejected, json!([stage]))?;
    }
    let delivery = r#"{"repository":"own/fix","merged":null,"gate":"failed","outcome":"rejected"}"#;
    let sent = "UPDATE run SET record = json_set(record, '$.fingerprint', 'x',
        '$.delivery', json(?1))";
    assert_eq!(repo.write(sent, [delivery])?, refusals.len());
    let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
    let often = [4, 1, 2].map(|at: usize| &tests[at]);
    let named = &plan.missed_tests;
    assert!(named.iter().eq(often), "{named:?}");
    for (id, minutes, code, often) in [
        (7, 10, 0, [4, 1, 2]),
        (8, 1, 0, [1, 2, 0]),
        (9, 1, 1, [4, 1, 2]),
    ] {
        let result = ["passed", "checks_failed"][code];
        let mut stage = standings::stage("verify", result, &[]);
        stage["meter"]["checks"] = json!([{"phase": "check", "index": 1, "code": code,
            "duration_ms": minutes * 60_000, "test": &tests[4]}]);
        standings::record(&repo, id, 0, Outcome::Rejected, json!([stage]))?;
        let plan = repo.plan(repo.discover(None)?, Runtime::Bun)?;
        let often = often.map(|at: usize| &tests[at]);
        let named = &plan.missed_tests;
        assert!(named.iter().eq(often), "{minutes} minutes, {named:?}");
    }
    Ok(())
}

fn ready(root: &Path, kind: Kind) -> Result<(Repo, u64)> {
    prepared(root, kind, "refusable", pair::waiting)
}

fn prepared(
    root: &Path,
    kind: Kind,
    name: &'static str,
    partner: fn(&Repo, Sample) -> Result<()>,
) -> Result<(Repo, u64)> {
    let repo = rebase::prepared_copy(root, name, |dir| {
        let repo = one(dir)?;
        partner(&repo, sample(Runtime::Bun))?;
        let hunt = found("upper bound", sample(Runtime::Bun).probe);
        assert_eq!(work(&repo, &[hunt], "supported")?.0, Outcome::Ready);
        Ok(())
    })?;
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
    let case = sample(Runtime::Bun);
    let fixed = case.source.replace(case.before, case.after);
    let indented = format!("    {fixed}");
    let mut crew = Crew::new(&[], "supported");
    crew.fixes = vec![edits(&[[case.path, case.source, &indented]]), case.fix()];
    let (outcome, crew) = hunt::work_as(&repo, crew)?;
    assert_eq!(outcome, Outcome::Ready);
    let run = repo.inspect(repo.last_run()?, true)?;
    assert_eq!(
        run["evidence"]["candidate"]["edit"]["edits"][0]["after"],
        indented
    );
    assert_eq!(
        heard(&crew, "repair", WHY),
        [true; 2],
        "the same patch again"
    );
    assert_eq!(heard(&crew, "repair", PATCH), [false; 2]);
    assert_eq!(heard(&crew, "review", WHY), [true; 2], "no reviewer knows");
    Ok(())
}

fn heard(crew: &Crew<'_>, step: &str, words: &str) -> Vec<bool> {
    assert!(!words.is_empty());
    let calls = crew.asked.iter().filter(|call| call.step == step);
    calls.map(|call| call.messages.contains(words)).collect()
}

fn read_again() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let (_, crew) = work(&repo, &[hunt], "incomplete")?;
    let (mut newest, mut drafts) = (String::new(), vec![]);
    let is_fix = |call: &&Call| ["repair", "review"].contains(&call.step);
    for call in crew.asked.iter().filter(is_fix) {
        if call.step == "repair" {
            newest = format!("{}(n, limit)", drafted(&call.messages));
            continue;
        }
        assert!(call.messages.contains(&newest), "a vote on a patch unseen");
        drafts.push(newest.clone());
    }
    drafts.dedup();
    assert!(drafts.len() > 1, "nobody read a second draft");
    Ok(())
}

fn overtaken() -> Result<()> {
    let voter = overtaken_by(None)?;
    overtaken_by(Some(&voter)).map(drop)
}

fn overtaken_by(writer: Option<&str>) -> Result<String> {
    let dir = tempdir()?;
    let (repo, row) = ready(dir.path(), Kind::Fix)?;
    refuse(&repo, row, WHY, false)?;
    let by_a_check = "UPDATE run SET record = json_remove(record, '$.delivery.note')
        WHERE record ->> '$.delivery.note' = ?1";
    assert_eq!(repo.write(by_a_check, [WHY])?, 1);
    if let Some(writer) = writer {
        let wrote = "UPDATE stage SET record = json_set(record, '$.meter.model', ?1)
            WHERE record ->> '$.action' = 'repair'";
        assert_eq!(repo.write(wrote, [writer])?, 2);
    }
    at_once(&repo)?;
    let (outcome, crew) = work(&repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    assert_eq!(heard(&crew, "repair", PATCH), [true], "the patch is gone");
    assert_eq!(heard(&crew, "review", WHY), [false; 2]);
    assert!(resume::apart(&repo, repo.last_run()?)? >= 3);
    let voter = crew.asked.iter().rfind(|call| call.step == "review");
    Ok(voter.context("no review")?.model.clone())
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
    let drafts = heard(&crew, "repair", &reason(9));
    assert_eq!(drafts, [true; 2], "the very first patch again");
    Ok(())
}

fn spent(harm: Severity) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let case = sample(Runtime::Bun);
    pair::waiting(&repo, case)?;
    let mut hunt = found("upper bound", case.probe);
    hunt["finding"]["target"] = json!(case.path);
    let mut crew = Crew::new(std::slice::from_ref(&hunt), "incomplete");
    crew.severity = Some(harm);
    crew.fixes = (1..=harm.rounds())
        .map(|nr| {
            let mut fix = case.fix();
            let twists = ".bind(null)".repeat(usize::from(nr));
            fix["edits"][0]["after"] = json!(format!("Math.min{twists}"));
            fix
        })
        .collect();
    let (outcome, crew) = hunt::work_as(&repo, crew)?;
    assert_eq!((outcome, crew.fixes.len()), (Outcome::Rejected, 0));
    let known = listed(&repo, Kind::Bug)?
        .into_iter()
        .find(|b| b.parent.is_some())
        .context("no lead")?;
    assert_eq!(known.takes, 1);
    if harm >= Severity::High {
        assert_eq!(known.state, Progress::Waiting);
        return returns(&repo, known);
    }
    assert_eq!(known.state, Progress::Done);
    let run = known.run.context("no run")?;
    let earlier = "UPDATE run SET record = json_set(record, '$.finished_ms',
        record ->> '$.finished_ms' - ?1) WHERE id = ?2";
    assert_eq!(repo.write(earlier, (3 * DAY_MS, run))?, 1);
    let ids = "SELECT json_quote(id) FROM line WHERE kind = 'bug' ORDER BY id";
    let before = repo.read::<u64>(ids, [])?;
    assert_eq!(before.len(), 3);
    let (_, crew) = hunt::work_as(&repo, Crew::new(&[hunt, nothing()], ""))?;
    assert!(!crew.steps().contains(&"repair"), "back before its time");
    assert_eq!(
        repo.read::<u64>(ids, [])?,
        before,
        "began anew beside its twin"
    );
    let bugs = listed(&repo, Kind::Bug)?;
    let found = bugs.iter().filter(|row| row.parent.is_some());
    assert_eq!(found.map(|row| row.id).collect::<Vec<_>>(), [known.id]);
    assert_eq!(repo.write(earlier, (2 * DAY_MS, run))?, 1);
    assert_eq!(work(&repo, &[], "supported")?.0, Outcome::Ready);
    Ok(())
}

fn returns(repo: &Repo, bug: Row) -> Result<()> {
    assert!(bug.after_ms > 0);
    assert_eq!(bug.tries, 0);
    let delay = "SELECT json_quote(body ->> '$.rest_until_ms' - (run.record ->> '$.finished_ms'))
        FROM line JOIN run ON run.id = line.run WHERE line.id = ?1";
    assert_eq!(repo.read::<u64>(delay, [bug.id])?, [DAY_MS]);
    assert_eq!(
        row_of(repo, bug.parent.context("no search")?)?.state,
        Progress::Done
    );
    let kept = repo.case_file(bug.id)?;
    assert!(kept["attempts"].to_string().contains(".bind(null)"));
    let case = sample(Runtime::Bun);
    commit(repo, case.path, Some(&format!("{}\n", case.source)))?;
    let (_, crew) = hunt::work_as(repo, Crew::new(&[nothing()], ""))?;
    assert!(!crew.steps().contains(&"repair"), "back before its time");
    let due = "UPDATE line SET after_ms = 0 WHERE id = ?1";
    assert_eq!(repo.write(due, [bug.id])?, 1);
    let (end, crew) = work(repo, &[], "no edit")?;
    assert_eq!(end, Outcome::NoRepair);
    assert!(heard(&crew, "repair", ".bind(null)").contains(&true));
    let run = row_of(repo, bug.id)?.run.context("no run")?;
    resume::charge_run(repo, run, Severity::High.limit_nano_usd())?;
    let again = row_of(repo, bug.id)?;
    assert_eq!((again.state, again.takes), (Progress::Waiting, 2));
    assert_eq!(repo.read::<u64>(delay, [bug.id])?, [2 * DAY_MS]);
    let run = again.run.context("no return")?;
    let trace = repo.inspect(run, false)?;
    let stages = trace["stages"].as_array().context("no stages")?;
    assert_eq!(stages[0]["action"], "prove");
    assert_eq!(stages[0]["result"], "reproduced");
    let repairs = stages.iter().filter(|stage| stage["action"] == "repair");
    assert_eq!(repairs.count(), Severity::High.rounds() as usize);
    let close = "UPDATE line SET state = 'done', outcome = 'no_repair' WHERE id = ?1";
    assert_eq!(repo.write(close, [bug.id])?, 1);
    let old = "UPDATE line SET body = json_remove(body, '$.rest_until_ms', '$.attempts.failures')
        WHERE kind IN ('bug','proof','fix')";
    assert!(repo.write(old, [])? > 1);
    let earlier = "UPDATE run SET record = json_set(record, '$.finished_ms',
        record ->> '$.finished_ms' - ?1) WHERE id = ?2";
    assert_eq!(repo.write(earlier, (2 * DAY_MS, run))?, 1);
    commit(
        repo,
        case.path,
        Some(&case.source.replace(case.before, case.after)),
    )?;
    let (end, crew) = work(repo, &[], "")?;
    assert_eq!(end, Outcome::Unproven);
    assert!(crew.asked.is_empty(), "paid after the bug disappeared");
    let gone = row_of(repo, bug.id)?;
    assert_eq!(gone.outcome, Some(end));
    assert_eq!(gone.bug()?.rest_until_ms, None);
    Ok(())
}

fn last_round() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    pair::waiting(&repo, sample(Runtime::Bun))?;
    let mut hunts = vec![found("upper bound", sample(Runtime::Bun).probe)];
    for (verdict, end) in [
        ("incomplete", Outcome::Rejected),
        ("no edit", Outcome::NoRepair),
    ] {
        assert_eq!(work(&repo, &hunts, verdict)?.0, end);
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
    rested(&repo)
}

fn rested(repo: &Repo) -> Result<()> {
    let earlier = "UPDATE run SET record = json_set(record, '$.finished_ms',
        record ->> '$.finished_ms' - ?1) WHERE id = ?2";
    let known = listed(repo, Kind::Bug)?
        .into_iter()
        .find(|b| b.parent.is_some())
        .context("no lead")?;
    assert_eq!((known.state, known.takes), (Progress::Done, 4));
    let run = known.run.context("no run")?;
    assert_eq!(repo.write(earlier, (7 * DAY_MS, run))?, 1);
    let (_, crew) = hunt::work_as(repo, Crew::new(&[nothing()], ""))?;
    assert!(!crew.steps().contains(&"repair"), "back before its time");
    assert_eq!(row_of(repo, known.id)?.state, Progress::Done);
    assert_eq!(repo.write(earlier, (2 * DAY_MS, run))?, 1);
    let (outcome, crew) = work(repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    assert_eq!(crew.steps().first(), Some(&"repair"), "judged anew");
    let fix = last(repo, Kind::Fix)?.id.to_string();
    symbiote(repo, &["refuse", &fix, "--because", WHY])?;
    let run = row_of(repo, known.id)?.run.context("no run")?;
    assert_eq!(repo.write(earlier, (17 * DAY_MS, run))?, 1);
    let fixed = sample(Runtime::Bun);
    commit(
        repo,
        fixed.path,
        Some(&fixed.source.replace(fixed.before, fixed.after)),
    )?;
    let (outcome, crew) = work(repo, &[], "")?;
    assert_eq!(outcome, Outcome::Unproven);
    assert!(crew.asked.is_empty(), "paid for a bug that is gone");
    let rejected = "UPDATE line SET outcome = 'rejected' WHERE id = ?1 AND state = 'done'";
    assert_eq!(repo.write(rejected, [known.id])?, 1);
    symbiote(repo, &["refuse", &known.id.to_string(), "--because", WHY])?;
    let run = row_of(repo, known.id)?.run.context("no run")?;
    assert_eq!(repo.write(earlier, (40 * DAY_MS, run))?, 1);
    hunt::work_as(repo, Crew::new(&[nothing()], ""))?;
    let row = row_of(repo, known.id)?;
    let end = (row.id, row.takes, row.outcome);
    assert_eq!(end, (known.id, 6, Some(Outcome::Rejected)), "refused");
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

fn told(kind: Kind, parent: Option<u64>, words: &str) -> Told {
    let case = sample(Runtime::Bun);
    let is_tested = kind == Kind::Bug && words == FLAW;
    let by_hand = kind == Kind::Fix;
    Told {
        kind,
        words: words.into(),
        parent,
        files: Vec::from_iter(is_tested.then(|| case.path.into())),
        test: is_tested.then(|| FLAWED.into()),
        patch: by_hand.then(|| words.into()),
        overrules: vec![],
    }
}

fn row_of(repo: &Repo, id: u64) -> Result<Row> {
    Ok(repo.above(id)?.remove(0))
}

fn tell(repo: &Repo, told: &Told) -> Result<u64> {
    repo.tell(told)?["id"].as_u64().context("no number")
}

fn merged() -> Result<()> {
    let dir = tempdir()?;
    let (repo, row) = prepared(dir.path(), Kind::Fix, "merged", pair::large)?;
    let bug = last(&repo, Kind::Bug)?;
    let flaw = |parent| told(Kind::Bug, Some(parent), FLAW);
    assert!(repo.tell(&flaw(row)).is_err(), "it is not merged yet");
    let run = bug.run.context("no run")?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    assert_eq!(blamed(&repo)?, [0; 4]);
    let older = "UPDATE line SET outcome = ?2 WHERE id = ?1";
    assert_eq!(repo.write(older, (row, "regression"))?, 1);
    let other = refuse(&repo, row, WHY, false);
    assert!(other.is_err(), "blamed a draft before the merged one");
    assert!(
        repo.tell(&flaw(row)).is_err(),
        "a draft before the merged one"
    );
    assert_eq!(repo.write(older, (row, "ready"))?, 1);
    assert!(repo.tell(&flaw(bug.id)).is_err(), "it is no fix");
    let id = tell(&repo, &flaw(row))?;
    assert_eq!(tell(&repo, &flaw(row))?, id, "added twice");
    assert_eq!(tell(&repo, &told(Kind::Bug, None, FLAW))?, id);
    assert_eq!(row_of(&repo, id)?.parent, Some(row));
    tell(&repo, &told(Kind::Fix, Some(id), FLAWLESS))?;
    let (outcome, crew) = work(&repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    assert_eq!(crew.steps(), ["judge", "review", "review"]);
    for call in &crew.asked {
        assert!(call.request.contains(FLAW), "{}", call.request);
        assert!(!call.request.contains("invariant\":"), "{}", call.request);
    }
    assert_eq!(blamed(&repo)?, [0; 4], "blamed before it is settled");
    let run = row_of(&repo, id)?.run.context("no run")?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    let [hunt, judge, repair, review] = blamed(&repo)?;
    assert_eq!([hunt, judge, repair], [0, 0, 4]);
    assert!(review >= 4, "whoever approved it was right");
    refuse(&repo, id, WHY, false)?;
    let [hunt, judge, repair, _] = blamed(&repo)?;
    let own = &repo.report(50)?["standings"]["repair"][AGENT]["unsound"]["tries"];
    assert_eq!(
        (hunt, repair, own.as_f64()),
        (0, 4, Some(1.0)),
        "a false alarm"
    );
    assert!(judge >= 4, "whoever believed it was right");
    let count = repo.rows(None, None)?.len();
    assert_eq!(refuse(&repo, row, WHY, false)?.id, row);
    assert_eq!(repo.rows(None, None)?.len(), count, "back in line");
    let [hunt, _, repair, review] = blamed(&repo)?;
    assert_eq!([hunt, repair], [0, 8]);
    assert!(review >= 4, "whoever approved it was right");
    Ok(())
}

fn untried() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let bug = tell(&repo, &told(Kind::Bug, None, FLAW))?;
    let fix = tell(
        &repo,
        &told(Kind::Fix, Some(bug), &FLAWLESS.replace("min", "max")),
    )?;
    for row in [fix, bug] {
        assert_eq!(
            refuse(&repo, row, WHY, false)?.outcome,
            Some(Outcome::Declined)
        );
        assert!(refuse(&repo, fix, WHY, false).is_err(), "it is gone");
    }
    let report = tell(&repo, &told(Kind::Bug, None, "It shows 12."))?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["find"]);
    assert_eq!(row_of(&repo, report)?.state, Progress::Taken);
    assert_eq!(files(&repo)?.parent, Some(report));
    let ended = [refuse(&repo, report, WHY, false)?, files(&repo)?].map(|row| row.outcome);
    assert_eq!(ended, [Outcome::Declined, Outcome::Stale].map(Some));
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

pub(super) fn legacy() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunts = vec![found("upper bound", sample(Runtime::Bun).probe)];
    for turn in 0..3 {
        let mut crew = Crew::new(&hunts, "incomplete");
        crew.fixes = (1..=5)
            .map(|nr| {
                let mut fix = sample(Runtime::Bun).fix();
                let twists = ".bind(null)".repeat(turn * 5 + nr);
                fix["edits"][0]["after"] = json!(format!("Math.min{twists}"));
                fix
            })
            .collect();
        crew.severity = Some(Severity::Critical);
        let (end, _) = hunt::work_as(&repo, crew)?;
        assert_eq!(end, Outcome::Rejected);
        resume::charge_repair(&repo, 200_000_000)?;
        hunts.clear();
    }
    let bug = last(&repo, Kind::Bug)?;
    assert_eq!((bug.tries, bug.takes), (3, 3));
    let rest = "UPDATE line SET tries = 0, after_ms = ?2,
        body = json_set(body, '$.rest_until_ms', ?2) WHERE id = ?1";
    let run = bug.run.context("no run")?;
    let finished = repo.inspect(run, false)?["finished_ms"]
        .as_u64()
        .context("no finish")?;
    let until = finished + 3 * DAY_MS;
    assert_eq!(repo.write(rest, (bug.id, until))?, 1);
    kept_rest(&repo, bug.id, run)?;
    let next = repo.first(repo.discover(None)?, &[ERGO])?.1;
    assert_eq!(next.map(|(_, row)| row.id), Some(bug.id), "legacy rest");
    for _ in 0..2 {
        let opened = Repo::open(dir.path())?;
        tell(&opened, &told(Kind::Bug, None, FLAW))?;
        let again = row_of(&opened, bug.id)?;
        assert_eq!((again.tries, again.takes, again.after_ms), (3, 3, 0));
        assert_eq!(again.bug()?.rest_until_ms, Some(until));
    }
    Ok(())
}

fn kept_rest(repo: &Repo, id: u64, run: u64) -> Result<()> {
    let asleep = |why: &str| -> Result<()> {
        let next = repo.first(repo.discover(None)?, &[ERGO])?.1;
        let (_, other) = next.context("ordinary work disappeared")?;
        assert_ne!(other.id, id, "{why}");
        assert_ne!(other.body.kind(), Kind::Bug, "{why}");
        assert_eq!(other.state, Progress::Waiting);
        Ok(())
    };
    let bill = "UPDATE stage SET record = json_set(record, '$.meter.estimated_nano_usd', ?1)
        WHERE run = ?2 AND record ->> '$.action' = 'prove'";
    let cap = Severity::Critical.limit_nano_usd();
    assert_eq!(repo.write(bill, (cap - 500_000_000, run))?, 1);
    asleep("the first two charges count")?;
    assert_eq!(repo.write(bill, (0, run))?, 1);
    let missing = "UPDATE stage SET record = json_set(record, '$.meter.request', 99,
        '$.meter.estimated_nano_usd', NULL) WHERE run = ?1 AND record ->> '$.action' = 'prove'";
    assert_eq!(repo.write(missing, [run])?, 1);
    asleep("unknown charge")?;
    let known = "UPDATE stage SET record = json_remove(record, '$.meter.request')
        WHERE run = ?1 AND record ->> '$.action' = 'prove'";
    assert_eq!(repo.write(known, [run])?, 1);
    let change = "UPDATE line SET after_ms = after_ms + ?1 WHERE id = ?2";
    assert_eq!(repo.write(change, (1, id))?, 1);
    asleep("explicit hold")?;
    assert_eq!(repo.write(change, (-1, id))?, 1);
    let feedback = "UPDATE run SET record = json_set(record, '$.feedback', ?1) WHERE id = ?2";
    assert_eq!(repo.write(feedback, ("false-positive", run))?, 1);
    asleep("refuted")?;
    assert_eq!(repo.write(feedback, (None::<String>, run))?, 1);
    let change = "UPDATE run SET record = json_set(record, '$.run.bug', ?1) WHERE id = ?2";
    let first = "SELECT json_quote(min(id)) FROM run WHERE record ->> '$.run.bug' = ?1";
    let first = repo.read::<u64>(first, [id])?[0];
    assert_eq!(repo.write(change, (None::<u64>, first))?, 1);
    asleep("incomplete history")?;
    assert_eq!(repo.write(change, (id, first))?, 1);
    let moved = "UPDATE run SET record = json_set(record, '$.outcome', 'stale',
        '$.delivery', json_object('repository','own/fix','gate','failed','outcome','stale',
            'is_sent_back',json('true'))) WHERE record ->> '$.run.bug' = ?1";
    assert_eq!(repo.write(moved, [id])?, 3);
    asleep("sent back repeatedly")?;
    let undo = "UPDATE run SET record = json_set(json_remove(record, '$.delivery'),
        '$.outcome', 'rejected') WHERE record ->> '$.run.bug' = ?1";
    assert_eq!(repo.write(undo, [id])?, 3);
    let twin = "INSERT INTO line (kind, words, body, same, added_by, state, outcome)
        SELECT kind, words, body, same, added_by, 'done', 'duplicate' FROM line WHERE id = ?1";
    assert_eq!(repo.write(twin, [id])?, 1);
    asleep("duplicate")?;
    let drop_twin = "DELETE FROM line WHERE id = (SELECT max(id) FROM line)
        AND kind = 'bug' AND outcome = 'duplicate'";
    assert_eq!(repo.write(drop_twin, [])?, 1);
    Ok(())
}

struct StopAt<W> {
    inner: W,
    after: usize,
    seen: usize,
    no_repair: bool,
}

impl<W: Workers> Workers for StopAt<W> {
    fn models(&self) -> &'static [&'static str] {
        self.inner.models()
    }
    fn need(&self) -> f64 {
        self.inner.need()
    }
    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        if matches!(step, Step::Repair(_)) {
            if self.seen >= self.after {
                if self.no_repair {
                    return Ok(Reply::Repair(None));
                }
                bail!("interrupted");
            }
            self.seen += 1;
        }
        self.inner.execute(step, plan, snapshot, sheet)
    }
}

fn twist(case: Sample, nr: usize) -> Value {
    assert!(nr > 0);
    let mut fix = case.fix();
    let twists = ".bind(null)".repeat(nr);
    fix["edits"][0]["after"] = json!(format!("Math.min{twists}"));
    assert_ne!(fix["edits"][0]["after"], case.before);
    fix
}

fn run_alone<'a>(repo: &Repo, case: Sample, crew: Crew<'a>) -> Result<(Outcome, Crew<'a>)> {
    let mut team = Team {
        sandbox: Disposable::new(case)?,
        model: crew,
    };
    let run = Controller {
        repo,
        options: hunting(0),
        emit: &mut |_| {},
    }
    .continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(repo, held)
    })?
    .context("no work")?;
    assert!(run.ticket.id > 0);
    assert!(run.ticket.bug.is_some());
    Ok((run.outcome, team.model))
}

fn cut_after_refusals(repo: &Repo, case: Sample, after: usize) -> Result<u64> {
    assert!(after > 0 && after < usize::from(Severity::High.rounds()));
    let mut crew = Crew::new(&[], "incomplete");
    crew.severity = Some(Severity::High);
    crew.fixes = (1..=after).rev().map(|nr| twist(case, nr)).collect();
    let mut workers = StopAt {
        inner: Team {
            sandbox: Disposable::new(case)?,
            model: crew,
        },
        after,
        seen: 0,
        no_repair: false,
    };
    let mut id = 0;
    for _ in 0..3 {
        let run = Controller {
            repo,
            options: hunting(0),
            emit: &mut |_| {},
        }
        .continue_round(&mut workers, (0, Held::new()), |_, _, held| {
            pair::join(repo, held)
        })?
        .context("no run")?;
        assert_eq!(run.outcome, Outcome::Interrupted);
        id = run.ticket.id;
        wake(repo)?;
    }
    assert!(id > 0);
    assert_eq!(workers.seen, after);
    assert_eq!(repo.inspect(id, false)?["outcome"], "interrupted");
    Ok(id)
}

fn interrupted_refusals() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    pair::waiting(&repo, case)?;
    let mut found = resume::found(case, None)?;
    found.harm = Some(Severity::High);
    let bug = repo.add_row(&found.draft())?;
    cut_after_refusals(&repo, case, 2)?;
    let mid = row_of(&repo, bug)?;
    assert_eq!(
        (mid.state, mid.tries, mid.after_ms),
        (Progress::Waiting, 1, 0)
    );
    assert_eq!(mid.bug()?.rest_until_ms, None);
    let mut crew = Crew::new(&[], "incomplete");
    crew.severity = Some(Severity::High);
    crew.fixes = (3..=6).rev().map(|nr| twist(case, nr)).collect();
    let (end, crew) = run_alone(&repo, case, crew)?;
    assert_eq!((end, crew.fixes.len()), (Outcome::Rejected, 2));
    let delay = "SELECT json_quote(body ->> '$.rest_until_ms' - (run.record ->> '$.finished_ms'))
        FROM line JOIN run ON run.id = line.run WHERE line.id = ?1";
    let parked = row_of(&repo, bug)?;
    assert_eq!(
        (parked.state, parked.tries, parked.takes),
        (Progress::Waiting, 0, 1)
    );
    assert_eq!(parked.outcome, None);
    assert!(parked.after_ms > 0);
    assert_eq!(repo.read::<u64>(delay, [bug])?, [DAY_MS]);
    assert_eq!(
        repo.write("UPDATE line SET after_ms = 0 WHERE id = ?1", [bug])?,
        1
    );
    let mut fresh = Crew::new(&[], "incomplete");
    fresh.severity = Some(Severity::High);
    fresh.fixes = (7..=11).rev().map(|nr| twist(case, nr)).collect();
    let (end, fresh) = run_alone(&repo, case, fresh)?;
    assert_eq!((end, fresh.fixes.len()), (Outcome::Rejected, 1));
    assert_eq!(heard(&fresh, "repair", ".bind(null)").first(), Some(&true));
    let again = row_of(&repo, bug)?;
    assert_eq!(
        (again.state, again.tries, again.takes),
        (Progress::Waiting, 0, 2)
    );
    assert_eq!(again.outcome, None);
    assert_eq!(repo.read::<u64>(delay, [bug])?, [2 * DAY_MS]);
    let trace = repo.inspect(again.run.context("no run")?, false)?;
    let stages = trace["stages"].as_array().context("no stages")?;
    assert_eq!(
        (&stages[0]["action"], &stages[0]["result"]),
        (&json!("prove"), &json!("reproduced"))
    );
    assert_eq!(
        stages.iter().filter(|s| s["action"] == "repair").count(),
        usize::from(Severity::High.rounds())
    );
    Ok(())
}

fn go_stale(repo: &Repo, case: Sample, run: u64) -> Result<()> {
    assert!(run > 0);
    let moved = case
        .source
        .replace("Math.max(n, limit)", "Math.max(n, limit) + 0");
    commit(repo, case.path, Some(&moved))?;
    let mut host = rebase::MemHost::at(repo.base()?.head);
    let mut settled = Value::Null;
    for _ in 0..4 {
        settled = repo.accept(run, || Ok(&mut host))?;
        if settled["outcome"].is_string() {
            break;
        }
    }
    assert_eq!(settled["outcome"], "stale");
    Ok(())
}

fn approved_resets_refusals() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = init(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
    pair::waiting(&repo, case)?;
    let mut found = resume::found(case, None)?;
    found.harm = Some(Severity::High);
    let bug = repo.add_row(&found.draft())?;
    cut_after_refusals(&repo, case, 3)?;
    let mid = row_of(&repo, bug)?;
    assert_eq!(
        (mid.state, mid.tries, mid.after_ms),
        (Progress::Waiting, 1, 0)
    );
    let mut ok = Crew::new(&[], "supported");
    ok.severity = Some(Severity::High);
    ok.fixes = vec![twist(case, 5)];
    let (end, _) = run_alone(&repo, case, ok)?;
    assert_eq!(end, Outcome::Ready);
    go_stale(&repo, case, row_of(&repo, bug)?.run.context("no run")?)?;
    let stale = row_of(&repo, bug)?;
    assert_eq!(
        (stale.state, stale.tries, stale.after_ms),
        (Progress::Waiting, 2, 0)
    );
    let mut third = Crew::new(&[], "incomplete");
    third.severity = Some(Severity::High);
    third.fixes = vec![twist(case, 6)];
    let mut workers = StopAt {
        inner: Team {
            sandbox: Disposable::new(case)?,
            model: third,
        },
        after: 1,
        seen: 0,
        no_repair: true,
    };
    let run3 = Controller {
        repo: &repo,
        options: hunting(0),
        emit: &mut |_| {},
    }
    .continue_round(&mut workers, (0, Held::new()), |_, _, held| {
        pair::join(&repo, held)
    })?
    .context("no third run")?;
    assert_eq!((run3.outcome, workers.seen), (Outcome::NoRepair, 1));
    let trace = repo.inspect(run3.ticket.id, false)?;
    let stages = trace["stages"].as_array().context("no stages")?;
    assert_eq!(
        stages.iter().filter(|s| s["action"] == "repair").count(),
        usize::from(Severity::High.rounds())
    );
    let open = row_of(&repo, bug)?;
    assert_eq!(
        (open.state, open.tries, open.after_ms),
        (Progress::Waiting, 3, 0)
    );
    assert_eq!((open.outcome, open.bug()?.rest_until_ms), (None, None));
    Ok(())
}
