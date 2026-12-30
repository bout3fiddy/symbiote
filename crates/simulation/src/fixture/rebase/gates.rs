use super::approved::two;
use super::*;
use crate::fixture::hunt::{at_once, found, one, work};
use crate::fixture::intent::listed;
use symbiote_core::accept::TRIES_MAX;
use symbiote_engine::line::Progress;

const LONG_FIX: &str = "Math                                                                  .min";
const WIDE_RULE: &str = "import { test, expect } from 'bun:test'\n\
    import { readFileSync } from 'node:fs'\n\
    const lines = readFileSync('range.ts', 'utf8').split('\\n')\n\
    test('short lines', () => expect(lines.filter((l) => l.length > 100)).toEqual([]))\n";

pub(super) fn replay(case: Sample) -> Result<()> {
    let all = [
        missing_history,
        parked_search,
        missing_log,
        busy_search,
        confirmed,
        beside_red,
        regressions,
        recovered_during_search,
        correction,
        local_checks,
        mended,
        |case| taken_over(case).context("a refused commit put on main by hand"),
        |case| flakes(case, false),
        |case| flakes(case, true),
        |case| sent_back(case, false).context("sent back, moved false"),
        |case| sent_back(case, true).context("sent back, moved true"),
    ];
    abreast(&all, |part| part(case)).map(drop)
}

fn beside_red(case: Sample) -> Result<()> {
    let ways = [
        (Gate::Failed, Gate::Failed),
        (Gate::Passed, Gate::Failed),
        (Gate::Passed, Gate::Missing),
        (Gate::Missing, Gate::Failed),
    ];
    abreast(&ways, |&(before, own)| {
        beside_main(case, before, own)
            .with_context(|| format!("main {before:?}, then {own:?}, then red"))
    })
    .map(drop)
}

fn flakes(case: Sample, denied: bool) -> Result<()> {
    let ways = [
        (true, Naming::Same, false, 1, !denied),
        (true, Naming::Same, false, 2, false),
        (false, Naming::Same, false, 1, true),
        (false, Naming::Same, false, 2, false),
        (false, Naming::Same, true, 4, true),
        (false, Naming::Same, true, 5, false),
        (false, Naming::Each, false, 4, true),
        (false, Naming::Each, false, 5, false),
        (false, Naming::Nothing, false, 2, true),
        (false, Naming::Nothing, false, 3, false),
    ];
    abreast(&ways, |&(is_first, naming, known, failures, passes)| {
        flaky(case, is_first, denied, failures, (naming, known, passes))
    })
    .map(drop)
}

fn flaky(
    case: Sample,
    merged: bool,
    denied: bool,
    failures: u32,
    (naming, known, passes): (Naming, bool, bool),
) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    let mut host = MemHost {
        main: repo.base()?.head,
        naming,
        denied,
        ..Default::default()
    };
    if known {
        let known = "UPDATE run
            SET record = json_set(record, '$.flaky', json_array('short lines')) WHERE id = ?1";
        assert_eq!(repo.write(known, [id])?, 1);
    }
    for _ in 0..if merged { 2 } else { 1 } {
        repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
    }
    assert_eq!(host.merges, u32::from(merged));
    host.failures = failures;
    let (mut last, mut retries) = (Value::Null, 0);
    for _ in 0..SETTLE_STEPS_MAX {
        last = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
        if last.get("outcome").is_some() {
            break;
        }
        assert!(last["pending"].is_object());
        retries += u32::from(last["rerun"] == true);
    }
    let landed = merged || passes;
    assert_eq!(last["outcome"], if landed { "landed" } else { "rejected" });
    assert_eq!(host.merges, u32::from(landed));
    let again = if merged {
        u32::from(!denied)
    } else {
        failures - u32::from(!passes)
    };
    assert_eq!(retries, again, "blamed the fix too early or too late");
    assert_eq!(host.reruns, u32::from(merged), "held up the line");
    let flaky = match naming {
        _ if merged => 0,
        Naming::Same | Naming::Member(_) => usize::from(known || passes),
        Naming::Each => 4,
        Naming::Nothing => 0,
    };
    assert_eq!(repo.flaky()?.len(), flaky);
    assert!(host.branch.is_none(), "left a branch behind");
    let gate = if passes { "passed" } else { "failed" };
    assert_eq!(last["delivery"]["gate"], gate);
    if !landed {
        let told = Some(REFUSAL);
        assert_eq!(open_bugs(&repo, true)?.len(), 1, "gave the bug up");
        let trace = repo.inspect(id, false)?;
        let last = trace["stages"].as_array().and_then(|stages| stages.last());
        assert_eq!(
            last.map(|stage| &stage["meter"]["summary"]),
            Some(&json!(told))
        );
    }
    Ok(())
}

fn sent_back(case: Sample, is_moved: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    crate::delivery::preflight(&repo)?;
    let mut hunts = vec![found("upper bound", case.probe)];
    let rounds = [
        ("incomplete", Outcome::Rejected),
        ("no edit", Outcome::NoRepair),
    ];
    for (verdict, end) in rounds.into_iter().take(if is_moved { 1 } else { 2 }) {
        assert_eq!(work(&repo, &hunts, verdict)?.0, end);
        hunts.clear();
        at_once(&repo)?;
    }
    for state in &[Progress::Waiting, Progress::Done][usize::from(is_moved)..] {
        assert_eq!(work(&repo, &[], "supported")?.0, Outcome::Ready);
        let id = repo.last_run()?;
        let earlier = intent::quarters(&repo, "review")?;
        let verdict = if is_moved {
            advance(&repo, case, Change::RejectedReview)?;
            require_review(&repo, id)?;
            Verdict::Reject
        } else {
            Verdict::Approve
        };
        let mut host = MemHost {
            failures: TRIES_MAX,
            ..MemHost::at(repo.base()?.head)
        };
        let mut probe = RebaseProbe::new(case, verdict)?;
        assert_eq!(follow(&repo, id, &mut host, &mut probe)?.0, "rejected");
        assert_eq!(repo.inspect(id, false)?["delivery"]["gate"], "failed");
        assert_eq!(probe.verify_calls, u32::from(is_moved));
        if is_moved {
            assert_eq!(intent::quarters(&repo, "review")?, earlier);
        }
        let bug = listed(&repo, Kind::Bug)?.pop().context("no bug")?;
        assert_eq!(bug.state, *state, "one more round, and only one");
        at_once(&repo)?;
    }
    Ok(())
}

fn mended(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    for (name, text) in [
        (
            "package.json",
            r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ),
        (
            "range.test.ts",
            "import { test } from 'bun:test'\ntest('loads', () => import('./range'))\n",
        ),
        ("unrelated.test.ts", WIDE_RULE),
    ] {
        fs::write(repo.root.join(name), text)?;
        repo.git(&["add", name])?;
    }
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "short lines"])?;
    let long = Sample {
        after: LONG_FIX,
        ..case
    };
    let id = proposal(&repo, long, Change::Overlap)?.ticket.id;
    let mut host = MemHost {
        main: repo.base()?.head,
        failures: 2,
        ..Default::default()
    };
    let mut last = Value::Null;
    for _ in 0..SETTLE_STEPS_MAX {
        last = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
        if last.get("outcome").is_some() {
            break;
        }
    }
    assert_eq!(last["outcome"], "rejected");
    after_refusal(&repo, id, case.path)?;
    let mut team = Team {
        model: Mender { case, turn: 0 },
        sandbox: Disposable::new(case)?,
    };
    crate::delivery::preflight(&repo)?;
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing mended run")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert_eq!(
        team.model.turn, 4,
        "mended without the test that refused it"
    );
    Ok(())
}

fn after_refusal(repo: &Repo, id: u64, path: &str) -> Result<()> {
    let bug = listed(repo, Kind::Bug)?.pop().context("missing bug")?;
    let rival = "INSERT INTO line (kind, parent, words, body, same, added_by, added_ms)
        SELECT kind, parent, words, json_set(body, '$.target', ?2, '$.claim.probe', ?2),
            ?2, added_by, ?3 FROM line WHERE id = ?1";
    assert_eq!(repo.write(rival, (bug.id, "other.ts", 1))?, 1);
    assert_eq!(repo.write(rival, (bug.id, path, 2))?, 1);
    let offered = repo.offered(symbiote_engine::now_ms()?)?;
    let bugs = offered.iter().filter(|row| row.kind == Kind::Bug);
    assert_eq!(
        bugs.map(|row| row.run).collect::<Vec<_>>(),
        [None, Some(id), None]
    );
    assert_eq!(
        repo.write(
            "DELETE FROM line WHERE same IN (?1, ?2)",
            ("other.ts", path)
        )?,
        2
    );
    Ok(())
}

fn taken_over(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let twice = Sample {
        before: "Math.max(n, limit)",
        after: "Math.max(n, limit)\n    - Math.abs(n - limit)",
        ..case
    };
    let repo = init(dir.path(), twice)?;
    let id = proposal(&repo, twice, Change::Overlap)?.ticket.id;
    let mut host = MemHost {
        main: repo.base()?.head,
        real: Some(repo.clone()),
        failures: 1,
        ..Default::default()
    };
    let mut probe = RebaseProbe::new(twice, Verdict::Approve)?;
    deliver(&repo, id, &mut host, &mut probe)?;
    let tried = deliver(&repo, id, &mut host, &mut probe)?;
    assert_eq!(tried["rerun"], true, "never refused: {tried}");
    repo.git(&["merge", "-q", "--ff-only", &host.candidate])?;
    host.main.clone_from(&host.candidate);
    host.failures = 0;
    let moved = deliver(&repo, id, &mut host, &mut probe)?;
    assert_eq!(moved["pending"]["base"], host.main, "{moved}");
    assert!(moved["pending"]["refused"].is_null());
    let old = "UPDATE line SET body = json_set(body, '$.refused', body ->> '$.base')
        WHERE kind = 'approval' AND run = ?1";
    assert_eq!(repo.write(old, [id])?, 1);
    let (outcome, errors) = follow(&repo, id, &mut host, &mut probe)?;
    assert_eq!(host.published.len(), 2, "never retried on the new base");
    assert_eq!((&*outcome, errors, host.merges), ("stale", 0, 0));
    Ok(())
}

struct Mender {
    case: Sample,
    turn: usize,
}

impl Model for Mender {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            self.turn += 1;
            let edit = |after: &str| edits(&[[self.case.path, self.case.before, after]]);
            Ok(response(match self.turn {
                1 => {
                    let told = &payload["correction"];
                    let patch = told["prior"]["approved_patch"].as_str();
                    assert!(patch.is_some_and(|diff| diff.contains(LONG_FIX)), "{told}");
                    assert_eq!(told["earlier_failures"], json!([REFUSAL]));
                    edit(LONG_FIX)
                }
                2 => {
                    let asked = q["messages"].as_array().and_then(|all| all.last());
                    let asked = asked.context("missing evidence")?.to_string();
                    assert!(asked.contains("short lines"), "untold: {asked}");
                    edit(self.case.after)
                }
                3 | 4 => json!({"approve":true,"reason":"supported"}),
                turn => bail!("unexpected call {turn}"),
            }))
        })
    }
}

fn beside_main(case: Sample, before: Gate, own: Gate) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    let base = run.host.main.clone();
    run.host.main_running = true;
    for (id, merges) in [(first, 1), (second, 2)] {
        for _ in 0..SETTLE_STEPS_MAX {
            run.step(id)?;
        }
        assert_eq!(run.host.merges, merges, "waited for main to finish");
        run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
    }
    (run.host.main_running, run.host.red) = (false, true);
    for sha in run.host.merged.clone() {
        run.host.failed_twice(sha);
    }
    if before != Gate::Passed {
        let checked = if before == Gate::Missing {
            run.repo.git(&["rev-parse", &format!("{base}^")])?
        } else {
            base.clone()
        };
        run.host.failed_twice(checked);
    }
    run.host.told.insert(base.clone(), Gate::Running);
    let waiting = run.step(second)?;
    assert!(
        waiting["pending"].is_object(),
        "blamed before main was known"
    );
    run.host.told.insert(base, before);
    let merged = "SELECT body -> '$.phase.monitoring' FROM line
        WHERE kind = 'approval' AND run = ?1";
    run.host.told.extend(
        run.repo
            .read::<String>(merged, [first])?
            .pop()
            .map(|head| (head, own)),
    );
    if run.step(second)?["outcome"].is_null() {
        assert_eq!(run.step(second)?["outcome"], "landed");
    }
    let first_fits = before != Gate::Passed;
    let earlier = [before, Gate::Failed][usize::from(before == Gate::Missing)];
    let second_fits = own == Gate::Failed;
    let between = [before, own][usize::from(second_fits)];
    for (id, own, before, fits) in [
        (first, own, earlier, first_fits),
        (second, Gate::Failed, between, second_fits),
    ] {
        let receipt = run.repo.inspect(id, false)?["delivery"].clone();
        assert_eq!(
            [&receipt["own"], &receipt["before"]],
            [&json!(own), &json!(before)]
        );
        let merged = receipt["merged"].as_str().context("not merged")?.to_owned();
        assert_eq!(
            run.repo.good_merges()?.contains(&merged),
            fits,
            "blamed for a red main at {id} with {receipt}"
        );
    }
    let came_back = &run.repo.report(200)?["north_star"]["came_back"];
    let is_first = !first_fits && own != Gate::Missing;
    assert_eq!(*came_back, u32::from(is_first) + u32::from(!second_fits));
    Ok(())
}

fn local_checks(case: Sample) -> Result<()> {
    for rejected in [false, true] {
        let dir = tempdir()?;
        let (repo, id) = proposed(dir.path(), case, Change::Disjoint)?;
        let file = repo.state_dir.join("github.json");
        let mut policy: Value = serde_json::from_slice(&fixture_bytes(&file)?)?;
        policy["checks"] = json!([]);
        policy["default_checks"] = json!([]);
        let digest = policy["verifier_sha256"].take();
        fs::write(&file, serde_json::to_vec(&policy)?)?;
        assert!(repo.github_policy().is_err(), "no checks at all");
        policy["verifier_sha256"] = digest;
        fs::write(file, serde_json::to_vec(&policy)?)?;
        if rejected {
            let check = "cat >/dev/null; echo rejected; echo changed";
            project::install(&repo, check)?;
        }
        let mut host = MemHost::at(repo.base()?.head);
        host.branch_running = true;
        host.main_running = true;
        for _ in 0..3 {
            repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
        }
        assert_eq!(host.merges, u32::from(!rejected));
        assert!(repo.approvals()?.is_empty());
    }
    Ok(())
}

const PLATFORM: (&str, &str) = ("platform", "cannot open device");
const INTEGRATION: (&str, &str) = ("integration", "bad offset");

fn land(run: &mut queued::Burst, id: u64, faults: Vec<(&'static str, &'static str)>) -> Result<()> {
    let count = run.host.merges;
    for _ in 0..SETTLE_STEPS_MAX {
        run.step(id)?;
        if run.host.merges > count {
            break;
        }
    }
    assert_eq!(run.host.merges, count + 1);
    let tip = run.host.main.clone();
    run.repo.git(&["reset", "-q", "--hard", &tip])?;
    if !faults.is_empty() {
        run.host.told.insert(tip.clone(), Gate::Failed);
        run.host.faults.insert(tip, faults);
    }
    let mut done = run.step(id)?;
    if done["outcome"].is_null() {
        done = run.step(id)?;
    }
    assert_eq!(done["outcome"], "landed");
    let asked = run.host.checked.len();
    assert_eq!(run.step(id)?, done);
    assert_eq!(run.host.checked.len(), asked);
    Ok(())
}

fn together(case: Sample, output: &'static str) -> Result<Vec<symbiote_engine::line::Row>> {
    let dir = tempdir()?;
    let mut pair = shared::pair(dir.path(), case)?;
    land(&mut pair.run, pair.ids[0], vec![(PLATFORM.0, output)])?;
    assert_eq!(pair.run.host.merges, 1);
    assert!(pair.run.repo.approvals()?.is_empty());
    open_bugs(&pair.run.repo, false)
}

fn regressions(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    land(&mut run, first, vec![PLATFORM])?;
    let before = open_bugs(&run.repo, false)?;
    land(&mut run, second, vec![PLATFORM, INTEGRATION])?;
    let after = open_bugs(&run.repo, false)?;
    let named = together(case, "at other.ts:9")?;
    let group = together(case, PLATFORM.1)?;
    let other = tempdir()?;
    let (mut recovery, [bad, good]) = two(other.path(), case)?;
    land(&mut recovery, bad, vec![PLATFORM])?;
    let seen = open_bugs(&recovery.repo, false)?;
    land(&mut recovery, good, vec![])?;
    let left = open_bugs(&recovery.repo, false)?;
    let counts = [
        before.len(),
        after.len(),
        named.len(),
        group.len(),
        seen.len(),
        left.len(),
    ];
    assert_eq!(
        counts,
        [1, 2, 1, 1, 1, 0],
        "first, second, named, group, flake, recovered"
    );
    assert_eq!(before[0].id, after[0].id);
    for (row, (job, tail)) in after.iter().zip([PLATFORM, INTEGRATION]) {
        assert!(row.words.contains(job));
        assert!(row.words.ends_with(tail));
    }
    assert_eq!(named[0].bug()?.target.as_deref(), Some("other.ts"));
    assert!(group[0].words.contains("range.ts") && group[0].words.contains("other.ts"));
    assert_eq!(run.host.reruns, 2);
    Ok(())
}

fn correction(case: Sample) -> Result<()> {
    use crate::fixture::hunt::{Crew, work_as};
    let dir = tempdir()?;
    let (repo, first) = proposed(dir.path(), case, Change::Overlap)?;
    let mut run = queued::Burst {
        host: MemHost::at(repo.base()?.head),
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    land(&mut run, first, vec![PLATFORM])?;
    let base = run.host.main.clone();
    let (end, finder) = work(&run.repo, &[], "one place")?;
    assert_eq!(end, Outcome::Written);
    assert_eq!(finder.steps(), ["find"]);
    let probe = case
        .probe
        .replace("(12, 9)).toBe(9)", "(12, NaN)).toBe(12)");
    let mut crew = Crew::new(&[found("absent bound", &probe)], "supported");
    let fix = "Number.isNaN(limit) ? n : Math.min(n, limit)";
    crew.fixes
        .push(edits(&[[case.path, "Math.min(n, limit)", fix]]));
    let (end, crew) = work_as(&run.repo, crew)?;
    assert_eq!(end, Outcome::Ready);
    for step in ["repair", "review"] {
        let call = crew
            .asked
            .iter()
            .find(|call| call.step == step)
            .context("missing request")?;
        for text in [PLATFORM.0, PLATFORM.1, "approved_patch", "Math.max"] {
            assert!(call.messages.contains(text), "{step} missed {text}");
        }
    }
    let next = run.repo.last_run()?;
    assert_eq!(run.repo.inspect(next, false)?["run"]["base"]["head"], base);
    land(&mut run, next, vec![PLATFORM])?;
    assert_eq!(run.host.reruns, 2);
    assert!(
        open_bugs(&run.repo, false)?.is_empty(),
        "reopened an unchanged failure"
    );
    Ok(())
}

fn recovered_during_search(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    land(&mut run, first, vec![PLATFORM])?;
    let repo = &run.repo;
    let report = open_bugs(repo, false)?.pop().context("missing report")?;
    let rival = "INSERT INTO line (kind, words, body, same, added_by)
        SELECT kind, 'ordinary', json_set(body, '$.claim', json('{}')), 'fresh', 'symbiote'
        FROM line WHERE id = ?1";
    assert_eq!(repo.write(rival, [report.id])?, 1);
    let mut due = repo.offered(symbiote_engine::now_ms()?)?;
    due.retain(|row| row.id >= report.id);
    assert_eq!(due[0].id, report.id, "a new bug went first");
    assert_eq!(due[0].harm, due[1].harm);
    assert_eq!(repo.write("DELETE FROM line WHERE same = 'fresh'", [])?, 1);
    assert_eq!(work(repo, &[], "")?.0, Outcome::Written);
    assert_eq!(repo.read::<String>(STATUS, [report.id])?, ["taken"]);
    land(&mut run, second, vec![INTEGRATION])?;
    assert_eq!(run.repo.read::<String>(STATUS, [report.id])?, ["stale"]);
    let open = open_bugs(&run.repo, false)?;
    assert_eq!(open.len(), 1);
    assert!(open[0].words.ends_with(INTEGRATION.1));
    Ok(())
}

fn confirmed(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [id, _]) = two(dir.path(), case)?;
    run.step(id)?;
    run.step(id)?;
    assert_eq!(run.host.merges, 1);
    let head = run.host.main.clone();
    run.host.told.insert(head.clone(), Gate::Failed);
    run.host.faults.insert(head.clone(), vec![PLATFORM]);
    let first = run.step(id)?;
    let flake = open_bugs(&run.repo, false)?;
    run.host.told.insert(head.clone(), Gate::Passed);
    run.host.faults.remove(&head);
    let end = run.step(id)?;

    let dir = tempdir()?;
    let (mut pair, [a, b]) = two(dir.path(), case)?;
    land(&mut pair, a, vec![("platform", "(fail) first")])?;
    land(&mut pair, b, vec![("platform", "(fail) next")])?;
    let repeated = open_bugs(&pair.repo, false)?;

    let dir = tempdir()?;
    let (mut pushed, [waiting, _]) = two(dir.path(), case)?;
    pushed.step(waiting)?;
    for sha in [pushed.host.main.clone(), pushed.host.candidate.clone()] {
        pushed.host.told.insert(sha.clone(), Gate::Failed);
        pushed.host.faults.insert(sha, vec![PLATFORM]);
    }
    pushed.step(waiting)?;
    assert!(open_bugs(&pushed.repo, false)?.is_empty());
    pushed.step(waiting)?;
    let outside = open_bugs(&pushed.repo, false)?;
    let counts = [flake.len(), repeated.len(), outside.len()];
    assert_eq!(counts, [0, 1, 1], "once, repeated job, human push");
    assert_eq!(first["rerun"], true);
    assert_eq!(end["delivery"]["gate"], "passed");
    assert_eq!(run.repo.report(200)?["north_star"]["came_back"], 0);
    assert!(repeated[0].words.contains("(fail) first"));
    assert!(repeated[0].words.ends_with("(fail) next"));
    assert_eq!(outside[0].parent, None);
    assert!(
        outside[0].words.contains("other.ts"),
        "{}",
        outside[0].words
    );
    assert!(outside[0].words.ends_with(PLATFORM.1));
    assert_eq!(pushed.host.merges, 0);
    let policy = pushed.repo.github_policy()?;
    let head = pushed.host.main.clone();
    pushed.host.told.insert(head.clone(), Gate::Passed);
    pushed.host.faults.remove(&head);
    pushed
        .repo
        .watch_main(&mut &mut pushed.host, &policy, &head)?;
    assert!(open_bugs(&pushed.repo, false)?.is_empty());
    assert_eq!(pushed.repo.report(200)?["north_star"]["came_back"], 0);
    Ok(())
}

const STATUS: &str = "SELECT json_quote(coalesce(outcome, state)) FROM line WHERE id = ?1";

fn missing_log(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let head = repo.base()?.head;
    let (host, calls) = crate::gateway::checks::main_checks(head.clone(), "failure");
    repo.watch_main(&mut host.clone(), &policy, &head)?;
    assert!(calls.try_iter().any(|ask| ask.ends_with("/logs")));
    let row = open_bugs(&repo, false)?.pop().context("missing red job")?;
    for _ in 0..symbiote_core::line::LOOKS_MAX {
        at_once(&repo)?;
        assert_eq!(work(&repo, &[], "gone")?.0, Outcome::NoFinding);
    }
    assert_eq!(repo.read::<String>(STATUS, [row.id])?, ["no_finding"]);
    repo.watch_main(&mut host.clone(), &policy, &head)?;
    assert!(
        open_bugs(&repo, false)?.is_empty(),
        "reopened without a log"
    );
    Ok(())
}

fn busy_search(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, _]) = two(dir.path(), case)?;
    land(&mut run, first, vec![PLATFORM])?;
    let repo = &run.repo;
    let policy = repo.github_policy()?;
    let head = repo.base()?.head;
    let (host, _calls) = crate::gateway::checks::main_checks(head.clone(), "success");
    during_search(repo, || {
        repo.watch_main(&mut host.clone(), &policy, &head).map(drop)
    })
}

fn during_search(repo: &Repo, mut check: impl FnMut() -> Result<()>) -> Result<()> {
    let row = open_bugs(repo, false)?.pop().context("missing red job")?;
    assert_eq!(work(repo, &[], "one place")?.0, Outcome::Written);
    let set = "UPDATE line SET state = ?2, run = ?3 WHERE parent = ?1 AND kind = 'files'";
    assert_eq!(repo.write(set, (row.id, "taken", repo.last_run()?))?, 1);
    check()?;
    assert_eq!(repo.read::<String>(STATUS, [row.id])?, ["taken"]);
    assert_eq!(repo.write(set, (row.id, "waiting", None::<u64>))?, 1);
    check()?;
    assert_eq!(
        repo.read::<String>(STATUS, [row.id])?,
        ["stale"],
        "forgot green"
    );
    Ok(())
}

fn missing_history(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [id, _]) = two(dir.path(), case)?;
    let base = run.host.main.clone();
    run.step(id)?;
    run.step(id)?;
    assert_eq!(run.host.merges, 1);
    let version = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(5));
    let (host, calls) = crate::gateway::checks::parked("main".into(), base, run.host.main, version);
    let done = run.repo.accept_with(id, ANY_TIME, || Ok(Some(host)))?;
    assert!(calls.try_iter().any(|ask| ask.contains("/jobs?")));
    assert_eq!(done["outcome"], "landed");
    assert_eq!(run.repo.report(200)?["north_star"]["came_back"], 0);
    assert!(open_bugs(&run.repo, false)?.is_empty());
    Ok(())
}

fn parked_search(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, second]) = two(dir.path(), case)?;
    land(&mut run, first, vec![PLATFORM])?;
    run.step(second)?;
    let (branch, head) = run.host.branch.take().context("missing branch")?;
    let repo = &run.repo;
    let version = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(4));
    let (host, calls) = crate::gateway::checks::parked(branch, head, run.host.main, version);
    during_search(repo, || {
        let step = repo.accept_with(second, ANY_TIME, || Ok(Some(host.clone())))?;
        assert!(step["pending"]["blocked_ms"].is_number());
        assert!(calls.try_iter().any(|ask| ask.contains("/jobs?")));
        Ok(())
    })
}
