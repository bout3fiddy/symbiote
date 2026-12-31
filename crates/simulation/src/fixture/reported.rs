use super::*;
use intent::by_rule;
use resume::{AnyStage, found};
use std::collections::BTreeSet;
use symbiote_core::line::{LOOKS_MAX, OPEN_MAX, Rank};
use symbiote_engine::line::{Find, put_back, take};
use symbiote_engine::{PROBE_BYTES_MAX, now_ms};
use symbiote_providers::boundless::{decode, encode};
use symbiote_providers::catalog::DEEPSEEK;

const WORDS: &str = "I asked for 12 with a limit of 9 and got 12 back, it should be 9";
const REPLAY: &str = "bun run totals --only 7";
const NOTE: &str = "clampToMaximum keeps the larger number";
const CROWD: usize = 10_050;
const REPORTERS: usize = 16;
const DECLINED: usize = 100;
const WRONG: &str = "gone.ts";

pub(super) fn replay() -> Result<()> {
    parts(&[
        unread,
        named,
        said_again,
        || searched(false).context("while main rests"),
        || searched(true).context("while main moves"),
        missed,
        unplaced,
        answered,
        resting,
        disputed_child,
        previous_child,
        second_proof,
        rediscovered,
        known,
        by_command,
        once_only,
        moved,
        outlived,
        given_up,
        tested,
        || found_before(false),
        || found_before(true),
        red_main,
        crowded,
        mixed,
        passed_over,
        outside_rows,
    ])
}

fn start(root: &Path, case: Sample) -> Result<Repo> {
    assert_eq!(case, sample(Runtime::Bun));
    rebase::prepared_copy(root, "reported", |dir| build(dir, case))
}

fn build(root: &Path, case: Sample) -> Result<()> {
    let repo = init(root, case)?;
    fs::write(
        root.join("other.ts"),
        "export const same = (n: number) => n\n",
    )?;
    repo.git(&["add", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    Ok(())
}

fn round(repo: &Repo, model: Reporter<'_>) -> Result<(Outcome, Vec<Action>, Vec<String>)> {
    round_of(repo, model, 99)
}

fn round_of(
    repo: &Repo,
    model: Reporter<'_>,
    hunts_per_day: u32,
) -> Result<(Outcome, Vec<Action>, Vec<String>)> {
    let mut actions = vec![];
    let mut team = Team {
        sandbox: Disposable::new(model.case)?,
        model,
    };
    let run = Controller {
        repo,
        options: hunting(hunts_per_day),
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                actions.push(action);
            }
        },
    }
    .continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(repo, held)
    })?
    .context("missing run")?;
    Ok((run.outcome, actions, team.model.hunters))
}

fn search<'a>(
    repo: &Repo,
    model: impl Fn() -> Reporter<'a>,
) -> Result<(Outcome, Vec<Action>, Vec<String>)> {
    let (end, actions, _) = round(repo, model())?;
    assert_eq!((end, &actions[..]), (Outcome::Written, &[Action::Find][..]));
    let found = &reports(repo, None)?;
    let is_open = |bug: &Value| bug["state"] == "waiting";
    assert!(found.iter().any(is_open), "an answer before the hunt");
    let before = repo.hunts_today()?;
    let ended = round_of(repo, model(), 0)?;
    assert_eq!(repo.hunts_today()?, before, "counted a report");
    Ok(ended)
}

fn unread() -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), sample(Runtime::Bun))?;
    assert!(reports(&repo, None)?.is_empty());
    assert!(!repo.state_dir.exists(), "a look at the list left a file");
    Ok(())
}

fn named() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    for (words, file) in [(" \n", None), (WORDS, Some("package.json"))] {
        assert!(
            report(&repo, words, file, None).is_err(),
            "took {words} {file:?}"
        );
    }
    let long = "é".repeat(2001);
    assert!(report(&repo, &long, None, None).is_err());
    for size in [0, PROBE_BYTES_MAX + 1] {
        let test = Some("x".repeat(size));
        let told = report(&repo, WORDS, Some(case.path), test);
        assert!(told.is_err(), "took a test of {size} bytes");
    }
    assert!(reports(&repo, None)?.is_empty(), "kept a refused report");
    pair::waiting(&repo, case)?;
    let lead = Sample {
        path: "other.ts",
        ..case
    };
    repo.add_row(&found(lead, None)?.draft())?;
    let told = report(&repo, WORDS, Some(case.path), None)?;
    let again = report(&repo, WORDS, Some(case.path), None)?;
    assert_eq!(told, again, "added twice");
    assert_eq!(told["state"], "waiting");
    let (end, actions, hunters) = search(&repo, || Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Hunt));
    assert_eq!(hunters.len(), 1);
    let fix = repo.approvals()?[0].run.context("missing ready fix")?;
    assert_eq!(repo.inspect(fix, false)?["run"]["target"], case.path);
    assert_eq!(open_bugs(&repo, false)?.len(), 1, "worked off a lead first");
    let bugs = reports(&repo, None)?;
    let [bug] = &bugs[..] else {
        bail!("{} rows", bugs.len());
    };
    assert_eq!(
        (&bug["state"], &bug["runs"]),
        (&json!("ready"), &json!([2, 3, fix]))
    );
    assert_eq!(bug["title"], "upper bound");
    let same = report(&repo, WORDS, Some(case.path), None)?;
    assert_eq!(
        same["id"], told["id"],
        "a bug with a fix ready is still open"
    );
    repo.git(&["merge", "-q", "--squash", &branch_of(bug)?])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "fix"])?;
    let fixed = "UPDATE run SET proof = json_set(proof, '$.candidate.edit.invariant', 'kept')
        WHERE id = ?1";
    assert_eq!(repo.write(fixed, [fix])?, 1);
    repo.done(fix, None, Some(&repo.base()?.head), None)?;
    let later = "UPDATE run SET record = json_set(record, '$.run.row',
        (SELECT id FROM line WHERE kind = 'behaviour')) WHERE id = 2";
    assert_eq!(repo.write(later, [])?, 1);
    let over = &reports(&repo, None)?[0];
    let own = (&over["state"], &over["runs"]);
    assert_eq!(own, (&json!("landed"), &json!([3, fix])), "a rule's looks");
    let left = repo.offered(now_ms()?)?;
    assert!(left.iter().all(|row| row.rank == Rank::Own));
    let again = report(&repo, WORDS, Some(case.path), None)?;
    assert_ne!(
        again["id"], told["id"],
        "a closed report swallowed a new one"
    );
    Ok(())
}

fn said_again() -> Result<()> {
    let case = sample(Runtime::Bun);
    let test = Some(case.probe);
    let words = (WORDS, Some("other.ts"), None);
    let both = (WORDS, Some(case.path), test);
    let other = ("It says too much", Some(case.path), test);
    let lives = [
        [words, both, other],
        [both, words, other],
        [both, other, words],
        [other, both, words],
        [words, other, both],
        [other, words, both],
    ];
    abreast(&lives, |&told| {
        let dir = tempdir()?;
        let repo = start(dir.path(), case)?;
        let mut said = vec![];
        for (words, file, test) in told {
            report(&repo, words, file, test.map(str::to_owned))?;
            if !said.contains(&words) {
                said.push(words);
            }
        }
        let open = open_bugs(&repo, false)?;
        assert_eq!(open.len(), 1, "one bug, two jobs");
        let (bug, kept) = (open[0].bug()?, open[0].words.lines());
        assert_eq!(BTreeSet::from_iter(kept), BTreeSet::from_iter(said));
        let given = bug.claim.as_ref().map(|claim| &*claim.probe);
        assert_eq!((given, bug.target.as_deref()), (test, Some(case.path)));
        let wrong = report(&repo, WORDS, Some(case.path), Some("other".to_owned()));
        assert!(wrong.is_err(), "a second test for one bug");
        let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
        assert_eq!((end, actions[0]), (Outcome::Ready, Action::Prove));
        Ok(())
    })
    .map(drop)
}

fn branch_of(bug: &Value) -> Result<String> {
    let branch = bug["fix"]["branch"].as_str();
    Ok(branch.context("missing fix")?.to_owned())
}

fn searched(is_moving: bool) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    report(&repo, WORDS, None, None)?;
    let model = || {
        let mut model = Reporter::new(&repo, case);
        model.is_moving = is_moving;
        model
    };
    let (end, actions, _) = search(&repo, model)?;
    assert_eq!(actions[..2], [Action::Hunt, Action::Prove]);
    assert_eq!(end, Outcome::Ready);
    let run = repo.inspect(repo.last_run()?, false)?;
    assert_eq!(run["run"]["target"], case.path, "stayed in the wrong file");
    assert_eq!(reports(&repo, None)?[0]["state"], "ready");
    let mut free = Reporter::new(&repo, case);
    (free.words, free.finds) = (None, false);
    let (_, actions, _) = round(&repo, free)?;
    assert_eq!(actions, [Action::Hunt], "took a bug whose fix is ready");
    Ok(())
}

fn missed() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    report(&repo, WORDS, None, None)?;
    broken_off(&repo)?;
    let blind = |place| {
        let mut model = Reporter::new(&repo, case);
        (model.place, model.finds) = (place, false);
        model
    };
    let told = || -> Result<Value> {
        let bug = reports(&repo, None)?.swap_remove(0);
        assert_eq!(bug["answer"], NOTE);
        Ok(bug["state"].clone())
    };
    let (end, ..) = round(&repo, blind(None))?;
    assert_eq!((end, told()?), (Outcome::NoFinding, json!("waiting")));
    let mut asked = BTreeSet::new();
    let (end, actions, _) = round(&repo, blind(Some(case.path)))?;
    assert_eq!((end, &actions[..]), (Outcome::Written, &[Action::Find][..]));
    for state in ["waiting", "waiting", "no_finding"] {
        if state == "no_finding" {
            broken_off(&repo)?;
        }
        let (end, actions, hunters) = round(&repo, blind(None))?;
        assert_eq!(
            (end, &actions[..]),
            (Outcome::NoFinding, &[Action::Hunt][..])
        );
        assert!(asked.insert(hunters[0].clone()), "asked {hunters:?} again");
        assert_eq!(told()?, state);
    }
    let base = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan_for_target(base, Runtime::Bun, case.path, None, None)?;
    assert!(plan.advice.covered_notes.is_empty(), "misled later hunts");
    let changed = format!("{}\n", case.source);
    fs::write(repo.root.join(case.path), changed)?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "newer"])?;
    let over = "UPDATE line SET state = 'done', outcome = coalesce(outcome, 'no_finding'),
        run = coalesce(run, (SELECT max(id) FROM run)), body = json_remove(body, '$.read')
        WHERE kind = 'files'";
    for is_dry in [false, true] {
        if is_dry {
            assert!(repo.write(over, [])? > 1);
        }
        let mut free = Reporter::new(&repo, case);
        (free.words, free.finds) = (None, false);
        let (_, actions, _) = round(&repo, free)?;
        assert_eq!(actions, [Action::Hunt], "never let go of a report");
    }
    Ok(())
}

fn broken_off(repo: &Repo) -> Result<()> {
    let mut cut = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = cut.round(&mut Cut)?.context("missing run")?;
    assert_eq!(run.outcome, Outcome::Interrupted);
    assert_eq!(reports(repo, None)?[0]["state"], "waiting", "lost a report");
    wake(repo)
}

fn unplaced() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    report(&repo, WORDS, None, None)?;
    for place in ["other.ts", "third.ts"] {
        fs::write(repo.root.join("third.ts"), "export const more = 1\n")?;
        repo.git(&["add", "third.ts"])?;
        let mut model = Reporter::new(&repo, case);
        model.place = Some(place);
        assert_eq!(round(&repo, model)?.1, [Action::Find]);
        repo.git(&["rm", "-qf", place])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "gone"])?;
    }
    broken_off(&repo)?;
    broken_off(&repo)?;
    let mut asked = BTreeSet::new();
    for state in ["waiting", "waiting", "no_finding"] {
        let mut model = Reporter::new(&repo, case);
        model.place = None;
        let (end, actions, searchers) = round(&repo, model)?;
        assert_eq!((end, actions), (Outcome::NoFinding, vec![Action::Find]));
        let family = symbiote_core::model_family(&searchers[0]).to_owned();
        assert!(asked.insert(family), "asked {searchers:?} again");
        assert_eq!(reports(&repo, None)?[0]["state"], state);
    }
    Ok(())
}

fn mixed() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let crowd = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < ?1)
        INSERT INTO line (kind, same, words, added_by, body)
        SELECT '[\"project\",\"behaviour\",\"invariant\",\"files\",\"bug\"]' ->> (n % 5),
            n, 'row ' || n, 'symbiote', '{}' FROM nr";
    assert_eq!(repo.write(crowd, [OPEN_MAX])?, OPEN_MAX as usize);
    let told = report(&repo, WORDS, Some(case.path), None)?;
    for _ in 0..2 {
        let again = report(&repo, WORDS, Some(case.path), None)?;
        assert_eq!(again["id"], told["id"], "one report, two rows");
    }
    let open = "SELECT json_quote(count(*)) FROM line WHERE state <> 'done'";
    assert_eq!(repo.read::<u32>(open, [])?, [OPEN_MAX + 1]);
    let next = repo.offered(symbiote_engine::now_ms()?)?;
    assert_eq!(told["id"], next[0].id, "a report behind the crowd");
    Ok(())
}

fn answered() -> Result<()> {
    let case = sample(Runtime::Bun);
    let lives = ["wrong_behavior", "wrong_invariant"];
    abreast(&lives, |&verdict| {
        let dir = tempdir()?;
        let repo = start(dir.path(), case)?;
        report(&repo, WORDS, None, None)?;
        let model = || Reporter {
            verdict,
            ..Reporter::new(&repo, case)
        };
        search(&repo, model)?;
        for nr in 1..3 {
            assert_eq!(
                reports(&repo, None)?[0]["state"],
                "waiting",
                "{verdict}: {nr}"
            );
            round(&repo, model())?;
        }
        let bug = &reports(&repo, None)?[0];
        assert_eq!(bug["state"], "refuted", "{verdict}");
        assert_eq!(bug["runs"].as_array().map(Vec::len), Some(7));
        let left = repo.offered(now_ms()?)?;
        assert!(left.iter().all(|row| row.rank == Rank::Own));
        Ok(())
    })
    .map(drop)
}

fn rediscovered() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let repo = start(dir.path(), case)?;
    let draft = found(case, Some(DEEPSEEK))?.draft();
    let id = repo.add_row(&draft)?;
    let mut crew = hunt::Crew::new(&[], "no edit");
    crew.severity = Some(symbiote_core::Severity::High);
    assert_eq!(hunt::work_as(&repo, crew)?.0, Outcome::NoRepair);
    resume::charge_run(&repo, 1, symbiote_core::Severity::High.limit_nano_usd())?;
    let before = repo.above(id)?;
    let attempts = repo.case_file(id)?["attempts"].clone();
    report(&repo, WORDS, None, None)?;
    let (end, actions, _) = search(&repo, || Reporter::new(&repo, case))?;
    assert_eq!((end, actions), (Outcome::Duplicate, vec![Action::Hunt]));
    assert_eq!(repo.above(id)?, before);
    let again = report(&repo, WORDS, Some(case.path), Some(case.probe.into()))?;
    assert_eq!(again["id"], id);
    assert_eq!(repo.offered(now_ms()?)?[0].id, id);
    assert_eq!(repo.above(id)?[0].takes, 1);
    assert_eq!(repo.case_file(id)?["attempts"], attempts);
    Ok(())
}

fn sleeping_child(dir: &Path, case: Sample) -> Result<(Repo, Value, Row)> {
    let repo = start(dir, case)?;
    let parent = report(&repo, WORDS, None, None)?;
    assert_eq!(round(&repo, Reporter::new(&repo, case))?.1, [Action::Find]);
    let mut crew = hunt::Crew::new(&[hunt::found("upper bound", case.probe)], "no edit");
    crew.severity = Some(symbiote_core::Severity::High);
    assert_eq!(hunt::work_as(&repo, crew)?.0, Outcome::NoRepair);
    resume::charge_run(&repo, 3, symbiote_core::Severity::High.limit_nano_usd())?;
    let rows = repo.rows(Some(Kind::Bug), None)?;
    let child = rows.into_iter().find(|row| row.run == Some(3));
    let child = child.context("missing child")?;
    assert!(child.bug()?.rest_until_ms.is_some());
    assert_eq!(reports(&repo, None)?[0]["state"], "waiting");
    Ok((repo, parent, child))
}

fn previous_child() -> Result<()> {
    let dir = tempdir()?;
    let (repo, _, child) = sleeping_child(dir.path(), sample(Runtime::Bun))?;
    let old = "UPDATE line SET state = 'done', outcome = 'no_repair', after_ms = 0 WHERE id = ?1";
    assert_eq!(repo.write(old, [child.id])?, 1);
    refuted(&repo, child)
}

fn disputed_child() -> Result<()> {
    let dir = tempdir()?;
    let (repo, _, child) = sleeping_child(dir.path(), sample(Runtime::Bun))?;
    refuted(&repo, child)
}

fn refuted(repo: &Repo, child: Row) -> Result<()> {
    let run = child.run.context("no repair")?;
    repo.feedback(run, symbiote_core::Feedback::FalsePositive)?;
    assert_eq!(reports(repo, None)?[0]["state"], "refuted");
    let ended = &repo.above(child.id)?[0];
    assert_eq!(ended.outcome, Some(Outcome::Refuted));
    assert_eq!(ended.bug()?.rest_until_ms, None);
    Ok(())
}

fn second_proof() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let (repo, parent, child) = sleeping_child(dir.path(), case)?;
    let proof = Told {
        kind: Kind::Proof,
        parent: parent["id"].as_u64(),
        words: WORDS.into(),
        files: vec![case.path.into()],
        test: Some(format!("{}\n", case.probe)),
        patch: None,
        overrules: vec![],
    };
    let answer = repo.tell(&proof);
    assert!(answer.is_err_and(|e| e.to_string().contains("has its test already")));
    assert_eq!(repo.above(child.id)?[0], child);
    Ok(())
}

fn resting() -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Bun);
    let (repo, parent, child) = sleeping_child(dir.path(), case)?;
    let repeated = report(&repo, WORDS, None, None)?;
    assert_eq!(repeated["id"], parent["id"]);
    assert_eq!(repo.offered(now_ms()?)?[0].id, child.id);
    assert_eq!(round(&repo, Reporter::new(&repo, case))?.0, Outcome::Ready);
    let fix = repo.approvals()?[0].run.context("missing fix")?;
    assert_eq!(repo.land_run(fix)?.outcome, Outcome::Landed);
    let answered = &reports(&repo, None)?[0];
    assert_eq!(answered["id"], parent["id"]);
    assert_eq!(answered["state"], "landed");
    Ok(())
}

fn known() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let lead = repo.add_row(&found(case, Some(DEEPSEEK))?.draft())?;
    let later = now_ms()? + 3_600_000;
    repo.write("UPDATE line SET after_ms = ?1", [later])?;
    report(&repo, WORDS, None, None)?;
    let (end, actions, _) = search(&repo, || Reporter::new(&repo, case))?;
    assert_eq!(
        (end, &actions[..]),
        (Outcome::Duplicate, &[Action::Hunt][..])
    );
    let [older, newer] = &reports(&repo, None)?[..] else {
        bail!("the find in line did not hear of the report");
    };
    assert_eq!(
        (&older["state"], &newer["id"]),
        (&json!("duplicate"), &json!(lead))
    );
    assert_eq!(
        (&newer["state"], &newer["words"]),
        (&json!("waiting"), &json!(WORDS))
    );
    assert_eq!(repo.offered(0)?[0].rank, Rank::Report);
    let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Prove));
    Ok(())
}

fn by_itself(root: &Path, case: Sample) -> Result<Repo> {
    let repo = start(root, case)?;
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    let find = Find {
        key: "limit".into(),
        words: WORDS.into(),
        replay: REPLAY.into(),
        commit: None,
    };
    idle::heard(&repo, &plan, find)?;
    Ok(repo)
}

fn alone(repo: &Repo, model: Reporter<'_>) -> Result<(Outcome, Vec<Action>, Vec<String>)> {
    let own = "UPDATE line SET after_ms = ?1 WHERE added_by = 'symbiote' AND state = 'waiting'";
    repo.write(own, [now_ms()? + 3_600_000])?;
    round(repo, model)
}

fn once_only() -> Result<()> {
    let case = sample(Runtime::Bun);
    let lives = [
        (None, "supported", 1),
        (Some(case.path), "none", 2),
        (Some(case.path), "wrong_behavior", 3),
    ];
    abreast(&lives, |&(place, verdict, runs)| {
        let dir = tempdir()?;
        let repo = by_itself(dir.path(), case)?;
        let model = || Reporter {
            is_automated: true,
            finds: verdict != "none",
            place,
            verdict,
            ..Reporter::new(&repo, case)
        };
        for _ in 0..runs.min(2) {
            alone(&repo, model())?;
        }
        let end = [Outcome::NoFinding, Outcome::Refuted][usize::from(runs == 3)];
        let ends = "SELECT json_quote(outcome) FROM line WHERE added_by = 'idle'";
        assert_eq!(repo.read::<Value>(ends, [])?, [json!(end)], "{verdict}");
        assert_eq!(repo.last_run()?, runs, "{verdict}: more than one look");
        Ok(())
    })
    .map(drop)
}

fn by_command() -> Result<()> {
    let case = sample(Runtime::Bun);
    let lives = [false, true];
    abreast(&lives, |&is_known| {
        let dir = tempdir()?;
        let repo = by_itself(dir.path(), case)?;
        let lead = repo.add_row(&found(case, Some(DEEPSEEK))?.draft())?;
        let is_lead = || -> Result<bool> { Ok(repo.offered(now_ms()?)?[0].id == lead) };
        let model = || Reporter {
            is_automated: true,
            ..Reporter::new(&repo, case)
        };
        assert!(is_lead()?, "a find with its test waits for a search");
        if is_known {
            let later = "UPDATE line SET after_ms = ?1 WHERE id = ?2";
            repo.write(later, [now_ms()? + 3_600_000, lead])?;
        } else {
            repo.write("DELETE FROM line WHERE id = ?1", [lead])?;
        }
        let (end, actions, _) = alone(&repo, model())?;
        assert_eq!((end, &actions[..]), (Outcome::Written, &[Action::Find][..]));
        let (end, actions, _) = alone(&repo, model())?;
        assert_eq!(actions[0], Action::Hunt);
        assert_eq!(
            end,
            [Outcome::Ready, Outcome::Duplicate][usize::from(is_known)]
        );
        let told = "SELECT json_quote(added_by) FROM line WHERE id = ?1";
        let told = repo.read::<String>(told, [lead])?;
        let is_kept = told.iter().all(|who| who == DEEPSEEK);
        assert!(is_kept || !is_known, "{told:?}");
        Ok(())
    })
    .map(drop)
}

fn moved() -> Result<()> {
    let case = sample(Runtime::Bun);
    let lives = [true, false];
    abreast(&lives, |&finds| {
        let dir = tempdir()?;
        let repo = start(dir.path(), case)?;
        report(&repo, WORDS, None, None)?;
        let mut model = Reporter::new(&repo, case);
        model.place = Some("other.ts");
        assert_eq!(round(&repo, model)?.0, Outcome::Written);
        repo.git(&["rm", "-q", "other.ts"])?;
        repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "gone"])?;
        let model = || Reporter {
            finds,
            ..Reporter::new(&repo, case)
        };
        search(&repo, model)?;
        for _ in 1..[LOOKS_MAX, 1][usize::from(finds)] {
            round(&repo, model())?;
        }
        let end = ["no_finding", "ready"][usize::from(finds)];
        assert_eq!(reports(&repo, None)?[0]["state"], end, "the file is gone");
        Ok(())
    })
    .map(drop)
}

fn outlived() -> Result<()> {
    let case = sample(Runtime::Bun);
    let lives = ["locate", "hunt"];
    abreast(&lives, |&step| {
        let dir = tempdir()?;
        let repo = start(dir.path(), case)?;
        let told = report(&repo, WORDS, None, None)?;
        intent::killed(&repo)?;
        let older = "UPDATE run SET record = json_set(record, '$.run.row', NULL,
            '$.run.bug', ?1, '$.run.target', ?2)";
        assert_eq!(repo.write(older, (told["id"].as_u64(), case.path))?, 1);
        let saved = "UPDATE next SET record = json_set(record, '$.step', ?1)";
        assert_eq!(repo.write(saved, [step])?, 1);
        let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
        assert_eq!((end, actions), (Outcome::Interrupted, vec![]), "{step}");
        assert_eq!(reports(&repo, None)?[0]["state"], "waiting", "{step}: lost");
        let (end, ..) = search(&repo, || Reporter::new(&repo, case))?;
        assert_eq!(end, Outcome::Ready, "{step}");
        Ok(())
    })
    .map(drop)
}

fn given_up() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let told = report(&repo, WORDS, None, None)?;
    assert_eq!(round(&repo, Reporter::new(&repo, case))?.1, [Action::Find]);
    let stuck = format!(
        "CREATE TRIGGER stuck BEFORE UPDATE ON line
        WHEN new.state = 'taken' AND new.parent = {}
        BEGIN SELECT raise(ABORT, 'stuck'); END",
        told["id"]
    );
    repo.write(&stuck, [])?;
    for state in ["waiting", "waiting", "interrupted"] {
        let mut free = Reporter::new(&repo, case);
        (free.words, free.finds) = (None, false);
        assert_eq!(round(&repo, free)?.1, [Action::Hunt], "stopped the others");
        assert_eq!(
            reports(&repo, None)?[0]["state"],
            state,
            "a report without end"
        );
        hunt::at_once(&repo)?;
    }
    Ok(())
}

fn outside_rows() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    repo.write("DELETE FROM next", [])?;
    assert!(reports(&repo, None)?.is_empty());
    let add = |values: &str| {
        let sql = format!(
            "INSERT INTO line (kind, added_by, same, words, body) VALUES ('bug', 'agent', {values})"
        );
        let script = "import sqlite3, sys\n\
            base = sqlite3.connect(sys.argv[1])\n\
            base.execute(sys.argv[2])\n\
            base.commit()";
        let base = repo.state_dir.join("symbiote.db");
        let mut python = Command::new("python3");
        python.args(["-I", "-c", script]).arg(base).arg(sql);
        process::run(&mut python, vec![], 4096, 10)
    };
    for wrong in [
        "'a', ' \t\n', '{}'",
        "'a', NULL, '{}'",
        "'a', printf('%2001d', 1), '{}'",
        "'a', x'00', '{}'",
        "'a', 'x', '[]'",
        "'', 'x', '{}'",
    ] {
        assert!(add(wrong).is_err(), "took a row with {wrong}");
    }
    add(&format!("'a', '{WORDS}', '{{\"target\":\"gone.ts\"}}'"))?;
    let (end, ..) = search(&repo, || Reporter::new(&repo, case))?;
    assert_eq!(end, Outcome::Ready);
    assert_eq!(reports(&repo, None)?[0]["runs"], json!([1, 2, 3]));
    Ok(())
}

fn tested() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let test = || Some(case.probe.to_owned());
    assert!(report(&repo, WORDS, None, test()).is_err(), "no file");
    let wrong = case.probe.replace("toBe(", "toBeLessThan(90 + ");
    assert_ne!(wrong, case.probe);
    let bug = report(&repo, WORDS, Some(case.path), Some(wrong))?;
    let id = bug["id"].as_u64().context("missing report")?;
    let grade = "UPDATE line SET body = json_set(body, '$.claim.severity', 'high') WHERE id = ?1";
    assert_eq!(repo.write(grade, [id])?, 1);
    let mut blind = Reporter::new(&repo, case);
    blind.finds = false;
    let (end, actions, _) = round(&repo, blind)?;
    assert_eq!(end, Outcome::NoFinding);
    assert_eq!(actions, [Action::Prove, Action::Hunt]);
    let row = repo.above(id)?.remove(0);
    assert!(row.bug()?.claim.is_none());
    assert_eq!(row.bug()?.harm, Some(symbiote_core::Severity::High));
    let (end, actions, _) = search(&repo, || Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Hunt));
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    report(&repo, WORDS, Some(case.path), test())?;
    let (end, actions, _) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!((end, actions[0]), (Outcome::Ready, Action::Prove));
    Ok(())
}

fn found_before(is_taken: bool) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let line = repo.store();
    let id = repo.add_row(&found(case, Some(DEEPSEEK))?.draft())?;
    let mut claim = None;
    if is_taken {
        keep(&repo, &json!({"run":{"id":1}}))?;
        claim = Some(line.change(|db| take(db, id, 1, 0))?);
    }
    let told = report(&repo, WORDS, Some(case.path), Some(case.probe.to_owned()))?;
    let heard = (&told["id"], &told["words"]);
    assert_eq!(heard, (&json!(id), &json!(WORDS)), "lost a report");
    assert_eq!(reports(&repo, None)?, [told], "a report nobody can see");
    if let Some(claim) = claim {
        line.change(|db| put_back(db, &claim, 0))?;
    }
    let row = repo.above(id)?.swap_remove(0);
    assert_eq!(
        row.bug()?.finder.as_deref(),
        Some(DEEPSEEK),
        "forgot who found it"
    );
    assert_eq!(
        repo.offered(0)?[0].rank,
        Rank::Report,
        "a report in the crowd"
    );
    if is_taken {
        return Ok(());
    }
    let later = now_ms()? + 60_000;
    repo.write("UPDATE line SET after_ms = ?1", [later])?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(&policy, json!({"include":[case.path]}).to_string())?;
    repo.policy(Some(&policy))?;
    let mut hunter = Reporter::new(&repo, case);
    hunter.words = None;
    let (end, actions, _) = round(&repo, hunter)?;
    assert_eq!(
        (end, &actions[..]),
        (Outcome::Duplicate, &[Action::Hunt][..])
    );
    let last = repo.inspect(repo.last_run()?, false)?;
    assert_eq!(last["stages"][0]["meter"]["reason"], "open_bug");
    Ok(())
}

fn red_main() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let test = "range.test.ts";
    fs::write(repo.root.join(test), checks::RANGE_TEST)?;
    repo.git(&["add", test])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "red"])?;
    let found = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan_for_target(found, Runtime::Bun, case.path, None, None)?;
    checks::observed(&repo, &plan.key(), json!([[test, "upper bound"]]))?;
    let told = report(&repo, WORDS, Some("other.ts"), None)?;
    let mut blind = Reporter::new(&repo, case);
    blind.finds = false;
    let (_, actions, _) = round(&repo, blind)?;
    assert_eq!(actions, [Action::Find], "a red test went first");
    assert_eq!(repo.inspect(1, false)?["run"]["row"], told["id"]);
    Ok(())
}

fn crowded() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    pair::waiting(&repo, case)?;
    let oldest = report(&repo, WORDS, Some(case.path), None)?;
    let crowd = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < ?1)
        INSERT OR IGNORE INTO line (kind, same, words, added_by, body)
        SELECT 'bug', n, 'bug ' || n, iif(n % 2, 'agent', 'symbiote'),
            json_object('target', 'gone.ts', 'runtime', 'bun') FROM nr";
    assert_eq!(repo.write(crowd, [CROWD])?, CROWD);
    let again = report(&repo, WORDS, Some(case.path), None)?;
    assert_eq!(again["id"], oldest["id"], "forgot what was reported first");
    let shared = &repo;
    std::thread::scope(|scope| {
        let report = |nr: usize| scope.spawn(move || add_words(shared, nr / 4));
        let reports: Vec<_> = (0..REPORTERS).map(report).collect();
        let ends = reports.into_iter().map(|report| report.join());
        ends.for_each(|end| end.expect("a reporter stopped").expect("a report was lost"));
    });
    assert_eq!(repo.bug_counts()?["open"], 2 + CROWD + REPORTERS / 4);
    let (mut seen, mut before) = (0, None);
    for _ in 0..=CROWD {
        let page = reports(&repo, before)?;
        let Some(last) = page.last() else {
            break;
        };
        seen += page.len();
        before = last["id"].as_u64();
        assert!(seen <= CROWD, "a page came twice");
    }
    assert_eq!(seen, 1 + CROWD / 2 + REPORTERS / 4, "a report vanished");
    let (end, _, _) = search(&repo, || Reporter::new(&repo, case))?;
    assert_eq!(end, Outcome::Ready);
    assert_eq!(repo.inspect(2, false)?["run"]["row"], oldest["id"]);
    repo.write(crowd, [OPEN_MAX as usize - 3 - REPORTERS / 4])?;
    for _ in 0..2 {
        assert_eq!(repo.bug_counts()?["open"], OPEN_MAX);
        let refused = report(&repo, "one too many", None, None);
        let refused = refused.err().context("a line without end")?;
        assert!(format!("{refused:#}").contains("open already"));
        let again = report(&repo, WORDS, Some(case.path), None)?;
        assert_eq!(again["id"], oldest["id"], "a full line forgot a report");
    }
    Ok(())
}

fn passed_over() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = start(dir.path(), case)?;
    let bug = report(&repo, WORDS, Some(case.path), Some(case.probe.to_owned()))?;
    let (path, line) = (case.path, case.source.trim_end());
    let fixed = line.replace(case.before, case.after);
    let patch = format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-{line}\n+{fixed}\n");
    repo.tell(&Told {
        kind: Kind::Fix,
        parent: bug["id"].as_u64(),
        words: "Apply the upper bound".into(),
        files: vec![],
        test: None,
        patch: Some(patch),
        overrules: vec![],
    })?;
    let (end, ..) = round(&repo, Reporter::new(&repo, case))?;
    assert_eq!(end, Outcome::Ready);
    let declined = repo.done(1, None, None, Some("not wanted"))?;
    assert_eq!(declined.outcome, Outcome::Declined);
    let again = "WITH RECURSIVE nr(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nr WHERE n < ?1)
        INSERT INTO line (kind, same, words, added_by, body)
        SELECT kind, n, 'again ' || n, added_by, body FROM nr, line WHERE kind = 'bug'";
    assert_eq!(repo.write(again, [DECLINED])?, DECLINED);
    let last = report(&repo, WORDS, Some("other.ts"), None)?;
    let mut blind = Reporter::new(&repo, case);
    blind.finds = false;
    let (end, actions, _) = round(&repo, blind)?;
    assert_eq!((end, actions), (Outcome::Written, vec![Action::Find]));
    let taken = &repo.inspect(2, false)?["run"]["row"];
    assert_eq!(*taken, last["id"], "hidden behind bugs that must wait");
    Ok(())
}

fn add_words(repo: &Repo, nr: usize) -> Result<()> {
    let words = format!("seen by several at once: {nr}");
    assert_eq!(report(repo, &words, None, None)?["words"], words);
    Ok(())
}

struct Reporter<'a> {
    repo: &'a Repo,
    case: Sample,
    words: Option<&'static str>,
    place: Option<&'static str>,
    finds: bool,
    is_moving: bool,
    is_automated: bool,
    verdict: &'static str,
    hunters: Vec<String>,
}

impl<'a> Reporter<'a> {
    fn new(repo: &'a Repo, case: Sample) -> Self {
        Self {
            repo,
            case,
            words: Some(WORDS),
            place: Some(case.path),
            finds: true,
            is_moving: false,
            is_automated: false,
            verdict: "supported",
            hunters: vec![],
        }
    }

    fn locate(&mut self, request: &Value) -> Result<Value> {
        let start = merge_payload(request)?;
        for part in ["path", "source", "neighbor", "companions", "focus"] {
            assert!(start[part].is_null(), "{part} hints at a file");
        }
        if std::mem::take(&mut self.is_moving) {
            fs::write(self.repo.root.join("third.ts"), "export const more = 1\n")?;
            self.repo.git(&["add", "third.ts"])?;
            self.repo
                .git(&["-c", "commit.gpgSign=false", "commit", "-qm", "newer"])?;
        }
        let is_told = request["messages"].to_string().contains(WRONG);
        let path = self.place.map(|place| [WRONG, place][usize::from(is_told)]);
        let files = path.map(|path| json!({"path":path,"why":"it holds the limit"}));
        Ok(json!({"how":NOTE,"files":files.as_slice()}))
    }
}

impl Model for Reporter<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?;
        let stage: Value = serde_json::from_str(stage_text(&request))?;
        let heard = stage["request"].to_string().replace('\\', "");
        let is_told = |words: &str| heard.contains(words);
        match self.words {
            Some(words) => assert!(is_told(words), "worked without the report"),
            None => assert!(stage["request"].is_null(), "told of a closed report"),
        }
        let told = [
            "Nobody saw this",
            "\"name\":\"limit\"",
            REPLAY,
            "\"commit\":\"",
        ];
        for told in told {
            assert_eq!(is_told(told), self.is_automated, "{told}");
        }
        assert!(
            !is_told("\"report\":") || !self.is_automated,
            "as a person's"
        );
        let told = stage["instructions"].as_str().context("missing words")?;
        let is_search = told.contains("Find the code each of them rests on");
        let is_mend = told.contains("Your previous probe");
        let is_hunt = is_mend || told.contains("OBJECTIVE:");
        let model = request["model"].as_str().context("missing model")?;
        if is_hunt || is_search {
            self.hunters.push(model.to_owned());
        }
        if is_search {
            let place = self.locate(&request)?;
            let answer = by_rule(&stage["request"], |_| place.clone());
            return decode(input.profile, response(answer));
        }
        if is_hunt && !self.finds {
            let answer = json!({"finding":null,"covered":NOTE});
            return decode(input.profile, response(answer));
        }
        AnyStage(self.case, self.verdict).complete(input)
    }
}
