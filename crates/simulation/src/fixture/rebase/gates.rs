use super::approved::grouped as two;
use super::*;
use crate::fixture::hunt::{at_once, found, one, work};
use crate::fixture::intent::listed;
use crate::gateway::checks::{PULL_JOB, Parent, Trial, comparison_at};
use symbiote_core::accept::TRIES_MAX;
use symbiote_engine::line::Progress;

const LONG_FIX: &str = "Math                                                                  .min";
const WIDE_RULE: &str = "import { test, expect } from 'bun:test'\n\
    import { readFileSync } from 'node:fs'\n\
    const lines = readFileSync('range.ts', 'utf8').split('\\n')\n\
    test('short lines', () => expect(lines.filter((l) => l.length > 100)).toEqual([]))\n";

pub(super) fn replay(case: Sample) -> Result<()> {
    let all = [
        per_job,
        skipped_parent,
        distinct_failures,
        shared_failure,
        |case| mixed_regression(case, true),
        |case| mixed_regression(case, false),
        unknown_failure,
        resumed_recheck,
        passing_peers,
        legacy_peers,
        deleted_branch,
        missing_fingerprint,
        consecutive,
        separate_pass,
        superseded_failure,
        older_pass,
        conflicting_checks,
        empty_attempt,
        failed_rerun,
        finished_approval,
        cancelled_parent,
        closed_across_merges,
        closed_across_pushes,
        overtaken,
        missing_history,
        parked_search,
        missing_log,
        legacy_report,
        other_workflow_green,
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

pub(in crate::fixture) struct Limited<M>(pub(in crate::fixture) M, pub(in crate::fixture) bool);

impl<M: Model> Model for Limited<M> {
    fn need(&self) -> f64 {
        self.0.need()
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let q = symbiote_providers::boundless::encode(input)?;
        let payload = merge_payload(&q)?;
        if !payload["evidence"]["bugs"].is_array() {
            return self.0.complete(input);
        }
        let mut reply = self.0.complete(Request {
            keep: None,
            ..input
        })?;
        let mut answer: Value = serde_json::from_str(&reply.text)?;
        assert_eq!(answer["bugs"][0]["bug"], 0);
        assert_eq!(answer["bugs"][1]["bug"], 1);
        if answer["bugs"][1]["test"].is_string() {
            let edits = answer["edits"].as_array_mut().context("missing edits")?;
            let test = edits
                .iter_mut()
                .find(|e| e["before"] == "")
                .context("missing test")?;
            let text = test["after"].as_str().context("no test")?;
            let (own, _) = text
                .rsplit_once("\n\ntest(")
                .context("missing partner test")?;
            test["after"] = json!(own);
            copies::hand_in(&answer);
        }
        answer["bugs"][1] = json!({"bug":1,
            "unfixed":"The public balance API does not specify negative inputs."});
        self.1 = true;
        reply.text = answer.to_string();
        input.kept(&reply)?;
        Ok(reply)
    }
}

fn reviewed(repo: &Repo, case: Sample, counted: bool) -> Result<u64> {
    if counted {
        counted_preflight(repo)?;
    } else {
        crate::delivery::preflight(repo)?;
    }
    approved_part(repo, case, script::Script::new(case)).map(|(id, _)| id)
}

pub(super) fn approved_part(repo: &Repo, case: Sample, model: impl Model) -> Result<(u64, u64)> {
    pair::waiting(repo, case)?;
    waiting_part(repo, case, model)
}

pub(super) fn waiting_part(repo: &Repo, case: Sample, model: impl Model) -> Result<(u64, u64)> {
    let partner = repo.last_run()?;
    let mut team = Team {
        model: Limited(model, false),
        sandbox: Disposable::new(case)?,
    };
    let run = intent::controller(repo, &mut |_| {}).round(&mut team)?;
    let run = run.context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready, "{}", case.path);
    assert!(team.model.1);
    assert!(run.ticket.undo.is_none(), "took the wrong work");
    assert_ne!(partner, run.ticket.id);
    let stages = repo.inspect(partner, false)?["stages"].clone();
    let last = stages.as_array().and_then(|all| all.last());
    assert_eq!(last.context("no shared draft")?["result"], "no_valid_edit");
    Ok((run.ticket.id, partner))
}

pub(super) fn survivor(root: &Path, case: Sample, counted: bool) -> Result<(Repo, u64)> {
    let name = if counted {
        "counted survivor"
    } else {
        "survivor"
    };
    let (repo, ids) = prepared(root, name, |dir| {
        let repo = init(dir, case)?;
        Ok(vec![reviewed(&repo, case, counted)?])
    })?;
    assert_eq!(ids.len(), 1);
    Ok((repo, ids[0]))
}

fn flaky(
    case: Sample,
    merged: bool,
    denied: bool,
    failures: u32,
    (naming, known, passes): (Naming, bool, bool),
) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = survivor(dir.path(), case, false)?;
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
        let mut team = Team {
            model: Limited(hunt::Crew::new(&[], "supported"), false),
            sandbox: Disposable::new(case)?,
        };
        let mut emit = |_| {};
        let mut ctl = intent::controller(&repo, &mut emit);
        let run = ctl.continue_round(&mut team, (0, Held::new()), |team, _, held| {
            if team.model.1 {
                return Ok(());
            }
            pair::join(&repo, held)
        })?;
        assert_eq!(run.context("missing retry")?.outcome, Outcome::Ready);
        let id = fixes(&repo, false)?[0];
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
        let bugs = listed(&repo, Kind::Bug)?;
        let bug = bugs
            .iter()
            .find(|row| row.run == Some(id))
            .context("no bug")?;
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
    let id = reviewed(&repo, long, false)?;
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
    let run = ctl.continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(&repo, held)
    })?;
    let run = run.context("missing mended run")?;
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
    let id = reviewed(&repo, twice, false)?;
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
            let answer = match self.turn {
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
            };
            Ok(response(pair::answer(&payload, answer)))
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
    let is_first = !first_fits && own != Gate::Missing;
    let regressed = u32::from(is_first) + u32::from(!second_fits);
    check_regressions(&run.repo, [first, second], regressed)
}

fn check_regressions(repo: &Repo, leads: [u64; 2], regressed: u32) -> Result<()> {
    let came_back = &repo.report(200)?["north_star"]["came_back"];
    for id in leads {
        let riders = "SELECT json_quote(id) FROM run WHERE record ->> '$.landed_under' = ?1";
        let riders = repo.read::<u64>(riders, [id])?;
        assert_eq!(riders.len(), 1);
        let receipt = &repo.inspect(id, false)?["delivery"];
        assert_eq!(*receipt, repo.inspect(riders[0], false)?["delivery"]);
    }
    assert_eq!(*came_back, 2 * regressed);
    Ok(())
}

fn local_checks(case: Sample) -> Result<()> {
    for rejected in [false, true] {
        let dir = tempdir()?;
        let (repo, id) = survivor(dir.path(), case, true)?;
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
    use crate::fixture::hunt::Crew;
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
    let mut team = Team {
        model: crew,
        sandbox: Disposable::new(case)?,
    };
    let mut emit = |_| {};
    let mut ctl = intent::controller(&run.repo, &mut emit);
    let next = ctl.continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::without_limit(&run.repo, case, held)
    })?;
    let next = next.context("missing correction")?;
    assert_eq!(next.outcome, Outcome::Ready);
    let crew = team.model;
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
    let next = next.ticket.id;
    assert_eq!(run.repo.inspect(next, false)?["run"]["base"]["head"], base);
    land(&mut run, next, vec![PLATFORM])?;
    assert_eq!(run.host.reruns, 1);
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

    let repeated = repeated_failure(case, true)?;
    let single = repeated_failure(case, false)?;
    assert_eq!(single.len(), 1);
    assert!(single[0].words.contains("(fail) first"));
    assert!(single[0].words.ends_with("(fail) next"));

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

fn repeated_failure(case: Sample, grouped: bool) -> Result<Vec<symbiote_engine::line::Row>> {
    let dir = tempdir()?;
    let prepare = if grouped { two } else { approved::two };
    let (mut pair, [a, b]) = prepare(dir.path(), case)?;
    land(&mut pair, a, vec![("platform", "(fail) first")])?;
    land(&mut pair, b, vec![("platform", "(fail) next")])?;
    let repeated = open_bugs(&pair.repo, false)?;
    assert_eq!(pair.host.reruns, 1);
    if grouped {
        check_regressions(&pair.repo, [a, b], 1)?;
    } else {
        assert_eq!(pair.repo.report(200)?["north_star"]["came_back"], 1);
    }
    Ok(repeated)
}

const STATUS: &str = "SELECT json_quote(coalesce(outcome, state)) FROM line WHERE id = ?1";

fn missing_log(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let head = repo.base()?.head;
    let (mut host, calls) = crate::gateway::checks::main_checks(head.clone(), "failure", 1);
    repo.watch_main(&mut host, &policy, &head)?;
    assert!(calls.try_iter().any(|ask| ask.ends_with("/logs")));
    close_report(&repo)?;
    repo.watch_main(&mut host, &policy, &head)?;
    assert!(calls.try_iter().any(|ask| ask.ends_with("/logs")));
    assert!(
        open_bugs(&repo, false)?.is_empty(),
        "reopened without a log"
    );
    Ok(())
}

fn other_workflow_green(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    for (workflow, end, count) in [(1, "failure", 1), (2, "success", 1), (1, "success", 0)] {
        let head = next_commit(&repo)?;
        let (mut host, _calls) = crate::gateway::checks::main_checks(head.clone(), end, workflow);
        repo.watch_main(&mut host, &policy, &head)?;
        assert_eq!(open_bugs(&repo, false)?.len(), count, "workflow {workflow}");
    }
    Ok(())
}

fn legacy_report(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let head = repo.base()?.head;
    let (host, _calls) = crate::gateway::checks::main_checks(head.clone(), "failure", 1);
    repo.watch_main(&mut host.clone(), &policy, &head)?;
    let row = open_bugs(&repo, false)?.pop().context("missing report")?;
    let legacy = "UPDATE line SET same = json_set(same, '$.check', 'default') WHERE id = ?1";
    assert_eq!(repo.write(legacy, [row.id])?, 1);
    repo.watch_main(&mut host.clone(), &policy, &head)?;
    let active = open_bugs(&repo, false)?;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, row.id);
    assert_eq!(active[0].words, row.words);
    Ok(())
}

fn busy_search(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, [first, _]) = two(dir.path(), case)?;
    land(&mut run, first, vec![PLATFORM])?;
    let repo = &run.repo;
    let policy = repo.github_policy()?;
    let head = repo.base()?.head;
    let (host, _calls) = crate::gateway::checks::main_checks(head.clone(), "success", 1);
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
    let row = open_bugs(repo, false)?.pop().context("missing report")?;
    let scoped = "UPDATE line SET same = json_set(same, '$.check', '1 / platform') WHERE id = ?1";
    assert_eq!(repo.write(scoped, [row.id])?, 1);
    let version = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(4));
    let (host, calls) = crate::gateway::checks::parked(branch, head, run.host.main, version);
    during_search(repo, || {
        let step = repo.accept_with(second, ANY_TIME, || Ok(Some(host.clone())))?;
        assert!(step["pending"]["blocked_ms"].is_number());
        assert!(calls.try_iter().any(|ask| ask.contains("/jobs?")));
        Ok(())
    })
}

fn consecutive(case: Sample) -> Result<()> {
    let mut counts = vec![];
    for history in [
        vec!["failure"],
        vec!["failure", "success", "failure"],
        vec!["failure", "failure"],
        vec!["cancelled", "failure"],
        vec!["failure", "skipped", "failure"],
    ] {
        let dir = tempdir()?;
        let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
        let policy = repo.github_policy()?;
        let mut commits = vec![];
        for &result in &history {
            commits.push((next_commit(&repo)?, result));
        }
        let head = repo.base()?.head;
        let (host, calls) = crate::gateway::checks::sequence(commits);
        repo.watch_main(&mut host.clone(), &policy, &head)?;
        let reads: Vec<_> = calls.try_iter().collect();
        let posts = reads.iter().filter(|ask| ask.starts_with("POST ")).count();
        let bugs = open_bugs(&repo, false)?;
        repo.watch_main(&mut host.clone(), &policy, &head)?;
        let again = calls.try_iter().count();
        eprintln!("main {history:?}: {} then {again} calls", reads.len());
        counts.push((posts, bugs.len(), again));
        if let Some(bug) = bugs.first() {
            assert_eq!(bug.parent, None);
            assert!(bug.words.contains("case-1"), "{}", bug.words);
            assert!(bug.words.contains(&format!("case-{}", history.len())));
        }
    }
    assert_eq!(
        counts,
        [(1, 0, 1), (1, 0, 1), (0, 1, 1), (0, 1, 1), (0, 1, 1)]
    );
    Ok(())
}

fn overtaken(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut run, ids) = two(dir.path(), case)?;
    run.host.main_running = true;
    for id in ids {
        for _ in 0..SETTLE_STEPS_MAX {
            run.step(id)?;
        }
        run.repo.git(&["reset", "-q", "--hard", &run.host.main])?;
        run.host
            .faults
            .insert(run.host.main.clone(), vec![PLATFORM]);
    }
    assert_eq!(run.host.merges, 2);
    run.host.main_running = false;
    for sha in &run.host.merged {
        run.host.told.insert(sha.clone(), Gate::Failed);
    }
    for _ in 0..SETTLE_STEPS_MAX {
        if run.step(ids[1])?["outcome"] == "landed" {
            break;
        }
    }
    assert_eq!(run.host.reruns, 0, "queued behind the newer main");
    let bugs = open_bugs(&run.repo, false)?;
    assert_eq!(bugs.len(), 1);
    assert_eq!(bugs[0].parent, None);
    Ok(())
}

fn next_commit(repo: &Repo) -> Result<String> {
    let change = ["commit", "--allow-empty", "-qm", "next"];
    repo.git(&[&["-c", "commit.gpgSign=false"], &change[..]].concat())?;
    Ok(repo.base()?.head)
}

fn older_pass(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, id) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let parent = repo.base()?.head;
    let mut host = MemHost::at(parent.clone());
    for _ in 0..2 {
        repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
    }
    assert_eq!(host.merges, 1);
    repo.git(&["merge", "--ff-only", &host.main])?;
    let tip = next_commit(&repo)?;
    let (remote, calls) = crate::gateway::checks::sequence(vec![
        (parent, "success"),
        (host.main.clone(), "failure"),
        (host.main, "success"),
        (tip.clone(), "failure"),
        (tip.clone(), "failure"),
    ]);
    repo.watch_main(&mut remote.clone(), &policy, &tip)?;
    let active = open_bugs(&repo, false)?;
    assert_eq!(active.len(), 1);
    let done = repo.accept_with(id, ANY_TIME, || Ok(Some(remote.clone())))?;
    assert_eq!(done["outcome"], "landed");
    repo.watch_main(&mut remote.clone(), &policy, &tip)?;
    let kept = open_bugs(&repo, false)?;
    assert_eq!(kept.len(), 1, "older pass retired current report");
    assert_eq!(kept[0].id, active[0].id);
    assert!(calls.try_iter().all(|ask| !ask.starts_with("POST ")));
    Ok(())
}

fn conflicting_checks(case: Sample) -> Result<()> {
    let mut kept = vec![];
    for (end, jobs, previous) in [
        ("failure", ["success", "failure"], "success"),
        ("failure", ["failure", "success"], "success"),
        ("cancelled", ["success", "success"], "success"),
        ("failure", ["failure", "success"], "failure"),
    ] {
        let dir = tempdir()?;
        let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
        let policy = repo.github_policy()?;
        let red = repo.base()?.head;
        let (mut host, _calls) = crate::gateway::checks::main_checks(red.clone(), "failure", 1);
        repo.watch_main(&mut host, &policy, &red)?;
        let active = open_bugs(&repo, false)?;
        assert_eq!(active.len(), 1);
        let head = next_commit(&repo)?;
        let (mut remote, calls) =
            crate::gateway::checks::mixed_jobs(head.clone(), end, jobs, previous);
        repo.watch_main(&mut remote, &policy, &head)?;
        assert!(calls.try_iter().all(|ask| !ask.starts_with("POST ")));
        let bugs = open_bugs(&repo, false)?;
        if let Some(row) = bugs.first() {
            assert_eq!(row.id, active[0].id);
            assert_eq!(row.words.contains("mixed"), previous == "failure");
        }
        kept.push(bugs.len());
    }
    assert_eq!(kept, [1, 1, 1, 1], "conflicting or cancelled checks");
    Ok(())
}

fn superseded_failure(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let first = repo.base()?.head;
    let red = next_commit(&repo)?;
    let history = vec![(first, "failure"), (red.clone(), "failure")];
    let (mut host, _calls) = crate::gateway::checks::sequence(history);
    repo.watch_main(&mut host, &policy, &red)?;
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    let head = next_commit(&repo)?;
    let runs = vec![(head.clone(), "failure"), (head.clone(), "success")];
    let (host, calls) = crate::gateway::checks::sequence(runs);
    for _ in 0..2 {
        repo.watch_main(&mut host.clone(), &policy, &head)?;
    }
    let reads: Vec<_> = calls.try_iter().collect();
    assert!(reads.iter().all(|ask| ask.starts_with("GET ")));
    let runs = reads.iter().filter(|ask| ask.contains("/actions/runs?"));
    assert_eq!(runs.count(), 1);
    let bugs = open_bugs(&repo, false)?;
    assert!(bugs.is_empty(), "kept superseded failure");
    Ok(())
}

fn finished_approval(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (mut pair, [first, _]) = approved::two(dir.path(), case)?;
    land(&mut pair, first, vec![])?;
    let repo = &pair.repo;
    let head = repo.base()?.head;
    let done = "SELECT json_quote(run) FROM line WHERE kind = 'approval' AND state = 'done'
        AND body ->> '$.phase.monitoring' = ?1";
    assert_eq!(repo.read::<u64>(done, [&head])?, [first]);
    assert!(open_bugs(repo, false)?.is_empty());
    let (mut host, _calls) = crate::gateway::checks::main_checks(head.clone(), "failure", 1);
    repo.watch_main(&mut host, &repo.github_policy()?, &head)?;
    assert_eq!(open_bugs(repo, false)?.len(), 1);
    Ok(())
}

fn failed_rerun(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let head = repo.base()?.head;
    let runs = vec![(head.clone(), "failure")];
    let (mut host, calls) = crate::gateway::checks::sequence_with_jobs(runs, true, 503);
    for expected in [1, 1, 0] {
        assert!(repo.watch_main(&mut host, &policy, &head)?);
        let requests: Vec<_> = calls.try_iter().collect();
        let posted = requests.iter().filter(|ask| ask.starts_with("POST "));
        let posts: Vec<_> = posted.collect();
        assert_eq!(posts.len(), expected, "rerun after an unchanged poll");
        assert!(posts.iter().all(|ask| ask.ends_with("/rerun-failed-jobs")));
        assert!(open_bugs(&repo, false)?.is_empty());
    }
    Ok(())
}

fn empty_attempt(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let parent = repo.base()?.head;
    let head = next_commit(&repo)?;
    let runs = vec![(parent, "failure"), (head.clone(), "failure")];
    let (host, calls) = crate::gateway::checks::sequence_with_jobs(runs, false, 202);
    for _ in 0..2 {
        repo.watch_main(&mut host.clone(), &policy, &head)?;
    }
    assert!(open_bugs(&repo, false)?.is_empty());
    let reads: Vec<_> = calls.try_iter().collect();
    assert!(reads.iter().any(|ask| ask.contains("/attempts/1/jobs?")));
    let posts: Vec<_> = reads
        .iter()
        .filter(|ask| ask.starts_with("POST "))
        .collect();
    assert_eq!(posts.len(), 1, "empty attempt retry");
    assert!(posts[0].ends_with("/actions/runs/2/rerun-failed-jobs"));
    Ok(())
}

fn separate_pass(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let parent = repo.base()?.head;
    let head = next_commit(&repo)?;
    let (mut host, calls) = crate::gateway::checks::sequence(vec![
        (parent.clone(), "failure"),
        (head.clone(), "success"),
        (head.clone(), "failure"),
    ]);
    repo.watch_main(&mut host, &repo.github_policy()?, &head)?;
    let bugs = open_bugs(&repo, false)?;
    assert!(bugs.is_empty(), "ignored a separate pass");
    let reads: Vec<_> = calls.try_iter().collect();
    assert!(!reads.iter().any(|ask| ask.contains(&parent)));
    let posts = reads.iter().filter(|ask| ask.starts_with("POST ")).count();
    assert_eq!(posts, 1);
    Ok(())
}

fn cancelled_parent(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let green = repo.base()?.head;
    let parent = next_commit(&repo)?;
    let id = proposal(&repo, case, Change::Overlap)?.ticket.id;
    let mut host = MemHost::at(parent.clone());
    for _ in 0..2 {
        repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
    }
    assert_eq!(host.merges, 1);
    let (remote, calls) = crate::gateway::checks::sequence(vec![
        (green, "success"),
        (parent, "cancelled"),
        (host.main, "failure"),
    ]);
    let done = repo.accept_with(id, ANY_TIME, || Ok(Some(remote)))?;
    assert_eq!(done["outcome"], "landed");
    assert_eq!(done["delivery"]["before"], "failed");
    assert_eq!(repo.report(200)?["north_star"]["came_back"], 0);
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    assert!(calls.try_iter().all(|ask| !ask.starts_with("POST ")));
    Ok(())
}

fn closed_across_pushes(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, _) = proposed(dir.path(), case, Change::Overlap)?;
    let policy = repo.github_policy()?;
    let mut parent = repo.base()?.head;
    for index in 0..3 {
        let head = next_commit(&repo)?;
        let commits = vec![(parent, "failure"), (head.clone(), "failure")];
        let (mut host, calls) = crate::gateway::checks::sequence(commits);
        repo.watch_main(&mut host, &policy, &head)?;
        assert!(calls.try_iter().all(|ask| !ask.starts_with("POST ")));
        let bugs = open_bugs(&repo, false)?;
        assert_eq!(bugs.len(), usize::from(index == 0), "reopened at {index}");
        if index == 0 {
            close_report(&repo)?;
        }
        parent = head;
    }
    let green = next_commit(&repo)?;
    let first = next_commit(&repo)?;
    let mut history = vec![
        (parent, "failure"),
        (green, "success"),
        (first.clone(), "failure"),
    ];
    let (mut host, calls) = crate::gateway::checks::sequence(history.clone());
    repo.watch_main(&mut host, &policy, &first)?;
    assert!(open_bugs(&repo, false)?.is_empty());
    let posts = calls
        .try_iter()
        .filter(|ask| ask.starts_with("POST "))
        .count();
    assert_eq!(posts, 1);
    let next = next_commit(&repo)?;
    history.push((next.clone(), "failure"));
    let (mut host, calls) = crate::gateway::checks::sequence(history);
    repo.watch_main(&mut host, &policy, &next)?;
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    assert!(calls.try_iter().all(|ask| !ask.starts_with("POST ")));
    Ok(())
}

fn closed_across_merges(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third]) = approved::grouped_queue(dir.path(), case)?;
    let mut run = queued::Burst {
        host: MemHost::at(repo.base()?.head),
        probe: RebaseProbe::new(case, Verdict::Approve)?,
        repo,
    };
    land(&mut run, first, vec![PLATFORM])?;
    assert_eq!(open_bugs(&run.repo, false)?.len(), 1);
    close_report(&run.repo)?;
    for id in [second, third] {
        land(&mut run, id, vec![PLATFORM])?;
        assert!(open_bugs(&run.repo, false)?.is_empty(), "reopened at {id}");
    }
    Ok(())
}

fn close_report(repo: &Repo) -> Result<()> {
    let row = open_bugs(repo, false)?.pop().context("missing red job")?;
    for _ in 0..symbiote_core::line::LOOKS_MAX {
        at_once(repo)?;
        assert_eq!(work(repo, &[], "gone")?.0, Outcome::NoFinding);
    }
    assert_eq!(repo.read::<String>(STATUS, [row.id])?, ["no_finding"]);
    assert!(open_bugs(repo, false)?.is_empty());
    Ok(())
}

fn per_job(case: Sample) -> Result<()> {
    use crate::gateway::checks::Parent::*;
    let ways = [
        Passed,
        NoLog,
        Same,
        Missing,
        AllSkipped,
        Pending,
        Cancelled,
        CancelledRun,
        OtherWorkflow,
        Unknown,
        Conflict,
        NewTest,
        Flaky,
    ];
    abreast(&ways, |&parent| {
        compare_job(case, parent).with_context(|| format!("parent {parent:?}"))
    })
    .map(drop)
}

fn compare_job(case: Sample, parent: crate::gateway::checks::Parent) -> Result<()> {
    use crate::gateway::checks::Parent::*;
    let dir = tempdir()?;
    let (mut run, [first, second]) = approved::two(dir.path(), case)?;
    run.step(first)?;
    let (branch, head) = run.host.branch.take().context("missing branch")?;
    let repo = &run.repo;
    if parent == Flaky {
        let known =
            "UPDATE run SET record = json_set(record, '$.flaky', json_array('(fail) fresh'))
            WHERE id = ?1";
        assert_eq!(repo.write(known, [first])?, 1);
        assert!(repo.flaky()?.contains(&"(fail) fresh".into()));
    }
    let base = run.host.main;
    let (host, calls) =
        crate::gateway::checks::comparison(branch.clone(), head.clone(), base.clone(), parent);
    let regression = matches!(parent, Passed | NoLog | NewTest | Flaky);
    let removed = regression || parent == Missing;
    let mut blocked = None;
    for _ in 0..if removed { 1 } else { 2 } {
        let step = repo.accept_with(first, ANY_TIME, || Ok(Some(host.clone())))?;
        assert_eq!(run.host.merges, 0);
        let requests: Vec<_> = calls.try_iter().collect();
        evidence_reads(&requests, removed, &branch);
        compared(repo, first, &head, &base, parent, regression)?;
        if matches!(parent, Flaky | Missing) {
            assert_eq!(step["rerun"], true);
            assert_eq!(step["pending"]["tries"], 1);
            assert!(repo.inspect(first, false)?["delivery"].is_null());
        } else if regression {
            assert_eq!(step["outcome"], "rejected", "{parent:?}");
            assert_eq!(step["delivery"]["gate"], "failed");
            assert_eq!(step["delivery"]["is_sent_back"], true);
            assert_eq!(fixes(repo, false)?, [second]);
            assert!(repo.approvals()?.iter().all(|row| row.run != Some(first)));
        } else {
            let job = &step["pending"];
            assert_eq!(job["phase"]["checking"], head, "{parent:?}");
            assert_eq!(job["tries"], 0);
            let since = job["blocked_ms"].as_u64().context("missing block time")?;
            assert_eq!(since, *blocked.get_or_insert(since));
            assert!(repo.inspect(first, false)?["delivery"].is_null());
        }
    }
    Ok(())
}

fn evidence_reads(requests: &[String], removed: bool, branch: &str) {
    let mut seen = std::collections::BTreeSet::new();
    let mut deleted = false;
    let mut absent = false;
    for request in requests {
        if request.starts_with("DELETE ") {
            assert!(request.ends_with(&format!("/git/refs/heads/{branch}")));
            assert!(!deleted);
            deleted = true;
            continue;
        }
        assert!(request.starts_with("GET "), "unexpected mutation");
        if request.ends_with(&format!("/git/ref/heads/{branch}")) {
            absent |= deleted;
        }
        if request.contains("/actions/") || request.contains("/check-") {
            assert!(seen.insert(request), "repeated evidence read {request}");
        }
    }
    assert_eq!(deleted, removed);
    assert_eq!(absent, removed);
    assert_eq!(
        seen.iter()
            .filter(|url| url.contains("/actions/runs?"))
            .count(),
        2
    );
    assert_eq!(
        seen.iter()
            .filter(|url| url.contains("/check-suites?"))
            .count(),
        2
    );
    assert!(
        seen.iter()
            .any(|url| url.ends_with("/actions/jobs/21/logs"))
    );
}

fn compared(
    repo: &Repo,
    first: u64,
    head: &str,
    base: &str,
    parent: crate::gateway::checks::Parent,
    regression: bool,
) -> Result<()> {
    use crate::gateway::checks::Parent::*;
    let query = "SELECT jobs FROM gate_failure WHERE run = ?1 AND head = ?2 AND parent = ?3";
    let rows = repo.read::<Value>(query, (first, head, base))?;
    assert_eq!(rows.len(), 1);
    let jobs = &rows[0];
    assert!(!jobs.to_string().contains("(fail)"));
    let status = match parent {
        Same | NewTest | Conflict => "failed",
        Passed | NoLog | Flaky => "passed",
        Missing => "absent",
        _ => "unknown",
    };
    let name = "1 / alpha";
    let candidate = jobs["candidate"]
        .as_array()
        .context("missing candidate jobs")?;
    assert_eq!(candidate.len(), 1);
    let job = &candidate[0];
    assert_eq!(job["name"], name);
    assert_eq!(job["parent_status"], status, "{parent:?}");
    assert_eq!(job["regression"], regression, "{parent:?}");
    let hash = job.get("fingerprint").context("missing fingerprint")?;
    if parent == NoLog {
        assert_eq!(hash, &Value::Null);
    } else {
        let digest = hash.as_str().context("missing digest")?;
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    if status == "passed" {
        assert_eq!(
            jobs["parent"],
            json!([{"name":"1 / beta","fingerprint":null}])
        );
    }
    Ok(())
}

struct Pull {
    id: u64,
    branch: String,
    head: String,
    parent: String,
}

impl Pull {
    fn publish(repo: &Repo, host: &mut MemHost, id: u64) -> Result<Self> {
        let sent = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut *host)))?;
        let (branch, head) = host.branch.take().context("missing publication")?;
        assert_eq!(sent["pending"]["phase"]["checking"], head);
        assert_eq!(sent["pending"]["base"], host.main);
        assert!(sent["pending"]["on"].is_null());
        Ok(Self {
            id,
            branch,
            head,
            parent: host.main.clone(),
        })
    }

    fn seed(&self, repo: &Repo, legacy: bool) -> Result<()> {
        use sha2::{Digest, Sha256};
        let test = "(fail) fresh";
        let mut digest = Sha256::new();
        digest.update((test.len() as u64).to_be_bytes());
        digest.update(test);
        let name = format!("1 / {PULL_JOB}");
        let mut jobs = json!({"candidate":[{
            "name":symbiote_core::clipped(&name, 128),
            "fingerprint":format!("{:x}", digest.finalize()),
            "parent_status":if legacy {"unknown"} else {"absent"},
            "regression":false
        }],"parent":[{"name":"1 / default","fingerprint":null}]});
        if !legacy {
            jobs["passed"] = json!([]);
        }
        let save = "INSERT INTO gate_failure (run, head, parent, jobs) VALUES (?1, ?2, ?3, ?4)";
        assert_eq!(
            repo.write(save, (self.id, &self.head, &self.parent, jobs.to_string()))?,
            1
        );
        assert_eq!(self.jobs(repo)?, jobs);
        Ok(())
    }

    fn jobs(&self, repo: &Repo) -> Result<Value> {
        let sql = "SELECT jobs FROM gate_failure WHERE run = ?1 AND head = ?2 AND parent = ?3";
        let mut rows = repo.read::<Value>(sql, (self.id, &self.head, &self.parent))?;
        assert_eq!(rows.len(), 1);
        assert!(rows[0]["candidate"][0]["name"].is_string());
        rows.pop().context("missing comparison")
    }

    fn poll(&self, repo: &Repo, trial: Trial) -> Result<Value> {
        self.poll_at(repo, &self.parent, Parent::Peer(trial))
    }

    fn poll_at(&self, repo: &Repo, tip: &str, parent: Parent) -> Result<Value> {
        let (host, calls) = comparison_at(
            self.branch.clone(),
            self.head.clone(),
            self.parent.clone(),
            tip.to_owned(),
            parent,
        );
        let step = repo.accept_with(self.id, ANY_TIME, || Ok(Some(host)))?;
        let reads: Vec<_> = calls.try_iter().collect();
        assert!(reads.iter().any(|ask| ask.contains(&self.head)));
        assert!(reads.iter().any(|ask| ask.contains(&self.parent)));
        Ok(step)
    }

    fn parked(&self, repo: &Repo, trial: Trial) -> Result<()> {
        let held = self.poll(repo, trial)?;
        assert_eq!(held["gate"], "failed");
        assert_eq!(held["pending"]["tries"], 0);
        assert_eq!(held["pending"]["phase"]["checking"], self.head);
        assert!(held["pending"]["blocked_ms"].is_number());
        assert_eq!(held["rerun"], false);
        Ok(())
    }

    fn retry(&self, repo: &Repo, trial: Trial) -> Result<()> {
        let retry = self.poll(repo, trial)?;
        assert_eq!(retry["rerun"], true);
        assert_eq!(retry["pending"]["tries"], 1);
        assert_eq!(retry["pending"]["phase"], "preparing");
        let jobs = self.jobs(repo)?;
        if let Trial::Passed(test) = trial {
            assert_eq!(jobs["candidate"][0]["name"], "1 / separate");
            assert_eq!(
                retry["pending"]["failed"],
                json!([format!("(fail) {test}")])
            );
        }
        assert_eq!(jobs["candidate"].as_array().map(Vec::len), Some(1));
        assert_eq!(jobs["candidate"][0]["parent_status"], "absent");
        assert_eq!(jobs["candidate"][0]["regression"], false);
        assert!(jobs["passed"].is_array());
        Ok(())
    }

    fn rejected(&self, repo: &Repo, host: &mut MemHost, trial: Trial) -> Result<()> {
        let again = Self::publish(repo, host, self.id)?;
        assert_ne!(again.head, self.head);
        assert_eq!(again.branch, self.branch);
        let end = again.poll(repo, trial)?;
        assert_eq!(end["outcome"], "rejected");
        assert_eq!(end["delivery"]["is_sent_back"], true);
        assert_eq!(end["delivery"]["gate"], "failed");
        Ok(())
    }
}

fn skipped_parent(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third, fourth]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    let three = Pull::publish(&repo, &mut host, third)?;
    let four = Pull::publish(&repo, &mut host, fourth)?;
    let shared = Trial::SkippedParent("fresh");
    one.retry(&repo, shared)?;
    two.retry(&repo, Trial::SkippedParent("other"))?;
    let failed = one.jobs(&repo)?;
    assert_eq!(failed["candidate"][0]["parent_status"], "absent");
    assert_eq!(failed["parent"][0]["name"], "1 / default");
    assert_eq!(failed["passed"], json!([]));
    assert_ne!(
        failed["candidate"][0]["fingerprint"],
        two.jobs(&repo)?["candidate"][0]["fingerprint"]
    );
    three.retry(&repo, Trial::Passed("third"))?;
    let name = format!("1 / {PULL_JOB}");
    let passed = json!([symbiote_core::clipped(&name, 128)]);
    assert_eq!(three.jobs(&repo)?["passed"], passed);
    assert!(open_bugs(&repo, false)?.is_empty());
    four.parked(&repo, shared)?;
    assert_eq!(four.jobs(&repo)?, failed);
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    Ok(())
}

fn distinct_failures(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    one.retry(&repo, Trial::Shared)?;
    two.retry(&repo, Trial::Distinct)?;
    let fingerprint = |jobs: Value| jobs["candidate"][0]["fingerprint"].clone();
    assert_ne!(fingerprint(one.jobs(&repo)?), fingerprint(two.jobs(&repo)?));
    one.rejected(&repo, &mut host, Trial::Shared)?;
    two.rejected(&repo, &mut host, Trial::Distinct)?;
    assert!(fixes(&repo, false)?.is_empty());
    assert_eq!(host.published.len(), 4);
    assert!(open_bugs(&repo, false)?.is_empty());
    Ok(())
}

fn shared_failure(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    two.seed(&repo, false)?;
    for _ in 0..3 {
        one.parked(&repo, Trial::Shared)?;
        two.parked(&repo, Trial::Shared)?;
    }
    assert_eq!(repo.write(lost::AGE, [second])?, 1);
    two.parked(&repo, Trial::Shared)?;
    for _ in 0..2 {
        one.parked(&repo, Trial::Green)?;
        two.parked(&repo, Trial::DeletedGreen)?;
    }
    let pure = one.jobs(&repo)?;
    assert_eq!(pure["candidate"].as_array().map(Vec::len), Some(1));
    assert_eq!(pure["candidate"][0]["parent_status"], "absent");
    assert_eq!(pure["candidate"][0]["regression"], false);
    let bugs = open_bugs(&repo, false)?;
    assert_eq!(bugs.len(), 1);
    let bug = &bugs[0];
    let name = format!("1 / {PULL_JOB}");
    let key = "SELECT same FROM line WHERE id = ?1";
    let expected = json!({"check":name,"head":host.main,"runs":[]});
    assert_eq!(repo.read::<Value>(key, [bug.id])?, [expected]);
    let title = format!(
        "{} failed on pull requests.",
        symbiote_core::clipped(&name, 128)
    );
    assert!(bug.words.starts_with(&title));
    for peer in [&one, &two] {
        let witness = format!("Run {} on {}", peer.id, peer.branch);
        assert!(bug.words.contains(&witness));
    }
    let close = "UPDATE line SET state = 'done', outcome = 'no_finding' WHERE id = ?1";
    assert_eq!(repo.write(close, [bug.id])?, 1);
    one.parked(&repo, Trial::Green)?;
    assert!(open_bugs(&repo, false)?.is_empty());
    assert_eq!(fixes(&repo, false)?, [first, second]);
    Ok(())
}

fn mixed_regression(case: Sample, explained: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    if explained {
        two.seed(&repo, false)?;
    }
    let end = one.poll(&repo, Trial::MixedGreen)?;
    let mixed = one.jobs(&repo)?;
    assert_eq!(mixed["candidate"][0]["parent_status"], "absent");
    assert_eq!(mixed["candidate"][0]["regression"], false);
    assert_eq!(mixed["candidate"][1]["name"], "1 / regression");
    assert_eq!(mixed["candidate"][1]["parent_status"], "passed");
    assert_eq!(mixed["candidate"][1]["regression"], true);
    assert_eq!(end["outcome"], "rejected", "explained = {explained}");
    assert_eq!(end["delivery"]["is_sent_back"], true);
    assert_eq!(end["delivery"]["gate"], "failed");
    assert_eq!(fixes(&repo, false)?, [second]);
    let trace = repo.inspect(first, false)?;
    let last = trace["stages"].as_array().and_then(|stages| stages.last());
    let failed = &last.context("missing stage")?["meter"]["summary"];
    let reason = failed.as_str().context("missing refusal")?;
    assert!(reason.starts_with("1 / regression:\n"));
    assert!(reason.contains("(fail) regression"));
    assert!(!reason.contains(PULL_JOB));
    assert!(!reason.contains("(fail) fresh"));
    assert_eq!(open_bugs(&repo, false)?.len(), usize::from(explained));
    Ok(())
}

fn unknown_failure(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let file = repo.state_dir.join("github.json");
    let mut policy: Value = serde_json::from_slice(&fixture_bytes(&file)?)?;
    assert!(policy["verifier_sha256"].is_string());
    policy["default_checks"] = json!([]);
    fs::write(file, serde_json::to_vec(&policy)?)?;
    assert!(repo.github_policy()?.required("main").is_empty());
    assert_eq!(repo.github_policy()?.required("proposal"), ["tests"]);
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    Pull::publish(&repo, &mut host, second)?.seed(&repo, false)?;
    let retry = one.poll(&repo, Trial::UnknownGreen)?;
    let jobs = one.jobs(&repo)?;
    assert_eq!(jobs["candidate"][0]["parent_status"], "absent");
    assert_eq!(jobs["candidate"][1]["name"], "1 / optional");
    assert_eq!(jobs["candidate"][1]["parent_status"], "unknown");
    assert_eq!(retry["rerun"], true);
    assert_eq!(retry["pending"]["tries"], 1);
    assert_eq!(retry["pending"]["phase"], "preparing");
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    Ok(())
}

fn resumed_recheck(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let original = repo.base()?.head;
    advance(&repo, case, Change::Overlap)?;
    let mut host = MemHost::at(repo.base()?.head);
    for id in [first, second] {
        let moved = repo.accept_with(id, ANY_TIME, || Ok(Some(&mut host)))?;
        assert_eq!(moved["pending"]["base"], host.main);
    }
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    one.seed(&repo, false)?;
    two.parked(&repo, Trial::Green)?;
    one.parked(&repo, Trial::Green)?;
    let held = two.poll(&repo, Trial::Green)?;
    assert_eq!(held["pending"]["proven_on"], original);
    assert!(held["pending"]["blocked_ms"].is_number());
    assert!(!repo.is_recheck_due(ANY_TIME));
    let evidence = two.jobs(&repo)?;
    host.branch = Some((two.branch.clone(), two.head.clone()));
    let next = repo.accept_with(second, ANY_TIME, || Ok(Some(&mut host)))?;
    assert_eq!(next["gate"], "passed");
    assert_eq!(next["pending"]["phase"]["checking"], two.head);
    assert_eq!(next["pending"]["proven_on"], original);
    assert!(next["pending"]["blocked_ms"].is_null());
    assert!(repo.is_recheck_due(ANY_TIME));
    assert_eq!(two.jobs(&repo)?, evidence);
    assert_eq!(host.main, two.parent);
    assert_eq!(host.merges, 0);
    Ok(())
}

fn passing_peers(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third, fourth]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    let three = Pull::publish(&repo, &mut host, third)?;
    let four = Pull::publish(&repo, &mut host, fourth)?;
    let name = format!("1 / {PULL_JOB}");
    for (peer, test) in [(&three, "third"), (&four, "fourth")] {
        peer.retry(&repo, Trial::Passed(test))?;
        let passed = json!([symbiote_core::clipped(&name, 128)]);
        assert_eq!(peer.jobs(&repo)?["passed"], passed);
    }
    two.seed(&repo, false)?;
    one.retry(&repo, Trial::Shared)?;
    three.rejected(&repo, &mut host, Trial::Passed("third"))?;
    assert_eq!(fixes(&repo, false)?, [first, second, fourth]);
    two.retry(&repo, Trial::Shared)?;
    four.rejected(&repo, &mut host, Trial::Passed("fourth"))?;
    one.rejected(&repo, &mut host, Trial::Shared)?;
    two.rejected(&repo, &mut host, Trial::Shared)?;
    assert!(open_bugs(&repo, false)?.is_empty());
    assert!(fixes(&repo, false)?.is_empty());
    Ok(())
}

fn legacy_peers(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    two.seed(&repo, true)?;
    for _ in 0..2 {
        one.parked(&repo, Trial::Shared)?;
        assert!(two.jobs(&repo)?.get("passed").is_none());
        assert!(open_bugs(&repo, false)?.is_empty());
    }
    two.parked(&repo, Trial::Shared)?;
    assert_eq!(two.jobs(&repo)?["passed"], json!([]));
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    Ok(())
}

fn deleted_branch(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    one.seed(&repo, true)?;
    assert_eq!(repo.write(lost::AGE, [first])?, 1);
    one.parked(&repo, Trial::DeletedRunning)?;
    assert!(one.jobs(&repo)?.get("passed").is_none());
    one.retry(&repo, Trial::Deleted)?;
    assert_eq!(host.published.len(), 1);
    one.rejected(&repo, &mut host, Trial::Shared)?;
    assert_eq!(host.published.len(), 2);
    assert_eq!(fixes(&repo, false)?, [second]);
    Ok(())
}

fn missing_fingerprint(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    let three = Pull::publish(&repo, &mut host, third)?;
    two.seed(&repo, false)?;
    one.parked(&repo, Trial::Shared)?;
    two.parked(&repo, Trial::Shared)?;
    three.parked(&repo, Trial::NoLog)?;
    let jobs = three.jobs(&repo)?;
    assert_eq!(jobs["candidate"][0].get("fingerprint"), Some(&Value::Null));
    assert_eq!(jobs["candidate"][0]["parent_status"], "absent");
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    assert_eq!(fixes(&repo, false)?, [first, second, third]);
    Ok(())
}

pub(super) fn moved_failures(case: Sample) -> Result<()> {
    assert_eq!(case.runtime, Runtime::Bun);
    assert_eq!(case.path, "range.ts");
    let all: [fn(Sample) -> Result<()>; 14] = [
        |case| moved_strikes(case, Parent::Pending, false),
        |case| moved_strikes(case, Parent::Pending, true),
        |case| moved_strikes(case, Parent::Running, true),
        |case| moved_strikes(case, Parent::Cancelled, false),
        |case| moved_strikes(case, Parent::Cancelled, true),
        |case| moved_strikes(case, Parent::CancelledRun, false),
        |case| moved_strikes(case, Parent::NoSuite, false),
        |case| moved_strikes(case, Parent::NoSuite, true),
        |case| moved_no_strike(case, Parent::Same),
        |case| moved_no_strike(case, Parent::EmptyMissing),
        moved_mixed_parent,
        |case| moved_peer_shared(case, false),
        |case| moved_peer_shared(case, true),
        moved_kept_branch,
    ];
    abreast(&all, |part| part(case)).map(drop)
}

fn moved_kept_branch(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, _]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let sent = repo.accept_with(first, ANY_TIME, || Ok(Some(&mut host)))?;
    let (old_branch, head) = host.branch.clone().context("missing publication")?;
    assert_eq!(sent["pending"]["phase"]["checking"], head);
    host.told.insert(head, Gate::Failed);
    host.main = next_commit(&repo)?;
    host.kept = 1;
    let moved = repo.accept_with(first, ANY_TIME, || Ok(Some(&mut host)))?;
    assert_eq!(moved["pending"]["base"], host.main);
    assert_eq!(moved["pending"]["phase"], "preparing");
    assert_eq!(moved["pending"]["tries"], 1);
    assert_ne!(moved["pending"]["branch"], old_branch);
    assert!(
        host.branch.is_none(),
        "leaked old branch after moved strike"
    );
    assert_eq!(host.deletes, 2);
    Ok(())
}

fn moved_strikes(case: Sample, parent: Parent, park_first: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    if park_first {
        let held = one.poll_at(&repo, &one.parent, parent)?;
        assert_eq!(held["pending"]["tries"], 0);
        assert_eq!(held["pending"]["failed"], json!([]));
        assert!(held["pending"]["blocked_ms"].is_number());
        assert_eq!(held["pending"]["phase"]["checking"], one.head);
    }
    let base2 = next_commit(&repo)?;
    let moved = one.poll_at(&repo, &base2, parent)?;
    assert_eq!(moved["pending"]["base"], base2);
    assert_eq!(moved["pending"]["phase"], "preparing");
    assert_eq!(moved["pending"]["tries"], 1);
    assert_eq!(moved["pending"]["failed"], json!(["(fail) fresh"]));
    assert!(moved["pending"]["blocked_ms"].is_null());
    assert!(repo.inspect(first, false)?["delivery"].is_null());
    host.main = base2;
    let again = Pull::publish(&repo, &mut host, first)?;
    assert_ne!(again.head, one.head);
    let base3 = next_commit(&repo)?;
    let end = again.poll_at(&repo, &base3, parent)?;
    assert_eq!(end["outcome"], "rejected");
    assert_eq!(end["delivery"]["is_sent_back"], true);
    assert_eq!(end["delivery"]["gate"], "failed");
    assert_eq!(fixes(&repo, false)?, [second]);
    Ok(())
}

fn moved_no_strike(case: Sample, parent: Parent) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, _]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let base2 = next_commit(&repo)?;
    let moved = one.poll_at(&repo, &base2, parent)?;
    assert_eq!(moved["pending"]["base"], base2);
    assert_eq!(moved["pending"]["phase"], "preparing");
    assert_eq!(moved["pending"]["tries"], 0);
    assert_eq!(moved["pending"]["failed"], json!([]));
    assert!(moved["pending"]["blocked_ms"].is_null());
    assert!(repo.inspect(first, false)?["delivery"].is_null());
    Ok(())
}

fn moved_mixed_parent(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let base2 = next_commit(&repo)?;
    let moved = one.poll_at(&repo, &base2, Parent::MixedUnknown)?;
    assert_eq!(moved["pending"]["base"], base2);
    assert_eq!(moved["pending"]["tries"], 1);
    assert_eq!(moved["pending"]["failed"], json!(["(fail) extra"]));
    host.main = base2;
    let again = Pull::publish(&repo, &mut host, first)?;
    let base3 = next_commit(&repo)?;
    let end = again.poll_at(&repo, &base3, Parent::MixedUnknown)?;
    assert_eq!(end["outcome"], "rejected");
    assert_eq!(end["delivery"]["is_sent_back"], true);
    assert_eq!(fixes(&repo, false)?, [second]);
    let reason = refusal_reason(&repo, first)?;
    assert!(reason.contains("1 / beta") && reason.contains("(fail) extra"));
    assert!(!reason.contains("1 / alpha") && !reason.contains("(fail) fresh"));
    Ok(())
}

fn moved_peer_shared(case: Sample, mixed: bool) -> Result<()> {
    let dir = tempdir()?;
    let (repo, [first, second, third]) = queued::pending(dir.path(), case)?;
    let mut host = MemHost::at(repo.base()?.head);
    let one = Pull::publish(&repo, &mut host, first)?;
    let two = Pull::publish(&repo, &mut host, second)?;
    two.seed(&repo, false)?;
    let base2 = next_commit(&repo)?;
    let trial = if mixed {
        Trial::UnknownGreen
    } else {
        Trial::Shared
    };
    let moved = one.poll_at(&repo, &base2, Parent::Peer(trial))?;
    assert_eq!(moved["pending"]["base"], base2);
    assert_eq!(moved["pending"]["phase"], "preparing");
    assert_eq!(open_bugs(&repo, false)?.len(), 1);
    if !mixed {
        assert_eq!(moved["pending"]["tries"], 0);
        assert_eq!(moved["pending"]["failed"], json!([]));
        return Ok(());
    }
    assert_eq!(moved["pending"]["tries"], 1);
    assert_eq!(moved["pending"]["failed"], json!(["(fail) optional"]));
    host.main = base2.clone();
    let rebased = repo.accept_with(third, ANY_TIME, || Ok(Some(&mut host)))?;
    assert_eq!(rebased["pending"]["base"], base2);
    let again = Pull::publish(&repo, &mut host, first)?;
    let peer = Pull::publish(&repo, &mut host, third)?;
    peer.seed(&repo, false)?;
    let base3 = next_commit(&repo)?;
    let end = again.poll_at(&repo, &base3, Parent::Peer(Trial::UnknownGreen))?;
    assert_eq!(end["outcome"], "rejected");
    assert_eq!(end["delivery"]["is_sent_back"], true);
    let reason = refusal_reason(&repo, first)?;
    assert!(reason.contains("1 / optional") && reason.contains("(fail) optional"));
    assert!(!reason.contains(PULL_JOB) && !reason.contains("(fail) fresh"));
    Ok(())
}

fn refusal_reason(repo: &Repo, id: u64) -> Result<String> {
    assert!(id > 0);
    let trace = repo.inspect(id, false)?;
    let last = trace["stages"].as_array().and_then(|stages| stages.last());
    let failed = &last.context("missing stage")?["meter"]["summary"];
    let reason = failed.as_str().context("missing refusal")?.to_owned();
    assert!(!reason.is_empty());
    Ok(reason)
}
