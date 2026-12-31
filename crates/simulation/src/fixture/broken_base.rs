use super::*;
use crate::samples::whole;
use symbiote_core::line::Kind;
use symbiote_core::schedule::{Batch, Slot};
use symbiote_core::{Candidate, Claim, Proof};
use symbiote_engine::{Sheet, now_ms};
use symbiote_providers::check_sandbox;

const HELD: u64 = 50;
const MARK: &str = "check_spec.py";
const LINTED: &str = r#"{"packageManager":"bun@1.3.5","scripts":{
"typecheck":"if grep -q broken check_spec.py||grep -qf check_spec.py range.ts; then exit 3; fi",
"test":"true"}}"#;
const ADDED: &str = "const Math = { min: globalThis.Math.min,
    max: (n: number, limit: number) => n + limit }\n";
const TURNED: &str = "const Math = { max: globalThis.Math.min, min: globalThis.Math.min }\n";

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let linted = Sample {
        metadata: LINTED,
        ..case
    };
    let cases: [fn(Sample) -> Result<()>; 13] = [
        |case| answered(case).context("a repair cut off after its answer"),
        |_| checks(sample(Runtime::Bun)),
        |case| patient_only(case).context("a check that passes only when patient"),
        waits,
        |case| expires(case, true).context("legacy red on the same revision"),
        |case| expires(case, false).context("renewed red on the same revision"),
        |case| loaded(case).context("a check in flight at expiry"),
        |case| held_pile(case).context("an update beside a held pile"),
        |case| beside(case).context("another repair of the same file"),
        |case| crowded(case).context("more held repairs than open runs"),
        |case| gone(case, TURNED, "mended\n").map(drop),
        |case| {
            gone(case, TURNED, "Math.min.n\n")
                .context("a draft that breaks a check over a fixed bug")
                .map(drop)
        },
        changed,
    ];
    abreast(&cases, |play| play(linted)).map(drop)
}

fn checks(case: Sample) -> Result<()> {
    assert!(!case.source.contains(case.after));
    assert!(case.source.contains(case.before));
    let fresh = |checks: &[&str], shared: Option<&str>, trips| {
        judged(case, checks, shared, trips, Sheet::default())
    };
    let is_patched = format!(
        "if grep -qF '{}' {}; then exit 3; fi",
        case.after, case.path
    );
    fresh(&[&is_patched], None, [3, 2]).context("a draft that breaks a check")?;
    let shared = Some("sh -c 'exit 3'");
    fresh(&["exit 3"], shared, [4, 1]).context("a check that fails on main")?;
    let patched = format!("grep -qF {} {}", case.after, case.path);
    let timed = format!("t=1; {patched} && t=2; echo a rule: failed in $t.05s; exit 1");
    let extra = format!("{patched} && echo another: failed; {timed}");
    fresh(&[&extra], None, [4, 2]).context("another failure of the same command")?;
    let opaque = format!("echo 0 failed; {patched} && echo changed; exit 1");
    fresh(&[&opaque], None, [4, 2]).context("a summary without a failure name")?;
    let command = format!("sh -c '{timed}'");
    let mut clean = Sheet::default();
    clean.known.insert(command.clone(), vec![]);
    judged(case, &[&timed], Some(&command), [4, 1], clean)
        .context("the same rule at another speed after a clean run")?;
    let dir = tempdir()?;
    let seen = dir.path().join("seen");
    let seen = seen.to_str().context("odd path")?;
    let once = format!("{is_patched}; test -e '{seen}' || {{ touch '{seen}'; exit 3; }}");
    fresh(&[&once], None, [4, 2]).context("a check that failed on main once")?;
    let is_plain = is_patched.replace("exit 3", "exit 0");
    let red = format!("{is_plain}; exit 3");
    fresh(&[&red, &is_patched], None, [4, 2]).context("a check main never reached")?;
    let [one, two] = ["one", "two"].map(|name| {
        let seen = dir.path().join(name);
        format!(
            "test -e '{0}' || {{ touch '{0}'; exit 3; }}",
            seen.display()
        )
    });
    let checks = [format!("{is_plain}; {one}"), format!("{is_patched}; {two}")];
    let checks = checks.each_ref().map(String::as_str);
    fresh(&checks, None, [5, 2]).context("two checks that failed on main once")?;
    patient(case)
}

fn changed(case: Sample) -> Result<()> {
    let kept = gone(case, ADDED, "mended\n").context("a bug that fails in another way")?;
    let (last, steps) = resume::next_round(&kept.1, case, "supported")?;
    assert_eq!(last.outcome, Outcome::Ready);
    assert!(steps.contains(&Action::Judge), "kept the old judgement");
    Ok(())
}

fn judged(
    case: Sample,
    checks: &[&str],
    shared: Option<&str>,
    [first, later]: [usize; 2],
    initial: Sheet,
) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    plan.recipe.checks = checks
        .iter()
        .map(|check| ["sh", "-c", check].map(str::to_owned).into())
        .collect();
    let snapshot = repo.snapshot(&plan)?;
    let step = candidate(&snapshot, case)?;
    let last = checks.last().context("missing failing command")?;
    let command = format!("sh -c '{}'", last.replace('\'', "'\\''"));
    let mut sandbox = Disposable::new(case)?;
    let mut known = initial.known;
    let ways = [(false, first), (false, later), (true, later)];
    for (is_fast, trips) in ways.into_iter().take(4 - checks.len()) {
        let mut sheet = Sheet {
            fast: is_fast,
            known,
            ..Sheet::default()
        };
        let before = sandbox.trips;
        let reply = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        let clean = sheet.known.get(&command).is_some_and(Vec::is_empty);
        assert_eq!(sheet.is_own, clean && shared.is_none(), "{command}");
        assert!(matches!(reply, Reply::Verify { checks: false, .. }));
        assert_eq!(sheet.shared.as_deref(), shared, "blamed the wrong side");
        assert!(
            shared.is_none() || sheet.correction.is_none(),
            "blamed the writer"
        );
        assert_eq!(sandbox.trips - before, trips, "measured main once more");
        assert!(!sheet.meter.differential_pass);
        assert_eq!(sheet.known.len(), 1);
        if before == 0 {
            assert_eq!(sheet.fresh.len(), 1);
            let measured = sheet.fresh.first().context("no fresh measurement")?;
            assert!(sheet.known.contains_key(measured));
            if checks.len() == 2 && !sheet.known[measured].is_empty() {
                let earlier = checks[0].replace('\'', "'\\''");
                assert_eq!(measured, &format!("sh -c '{earlier}'"));
            }
        } else {
            assert!(sheet.fresh.is_empty());
        }
        known = sheet.known;
    }
    Ok(())
}

fn candidate(snapshot: &Snapshot, case: Sample) -> Result<Step> {
    assert!(!case.probe.is_empty());
    assert!(snapshot.path().is_absolute());
    let proof = Proof {
        claim: Claim {
            title: "limit".into(),
            probe: case.probe.into(),
            ..Claim::default()
        },
        failure: "expected 9".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let edit = whole(snapshot.path(), case.fix())?;
    Ok(Step::Verify(Candidate { proof, edit }))
}

fn patient(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let step = candidate(&snapshot, case)?;
    let mut sandbox = Disposable::new(case)?;
    let failure = "echo '(fail) limit'; echo 'Ran 1 test across 1 file.'; exit 1";
    let changed = format!("grep -qF '{}' {} || exit 0", case.after, case.path);
    let cases = [
        (false, failure, false, true),
        (false, "exit 124", false, false),
        (true, "exit 0", true, false),
        (true, "exit 124", false, false),
    ];
    for (nr, (fast, again, passes, own)) in cases.into_iter().enumerate() {
        let mark = dir.path().join(format!("seen-{nr}"));
        let seen = format!(
            "test ! -e '{0}' || {{ {again}; }}; touch '{0}'",
            mark.display()
        );
        let first = if fast { "exit 3" } else { failure };
        let command = format!("{changed}; {seen}; {first}");
        plan.recipe.checks = vec![vec!["sh".into(), "-c".into(), command]];
        let mut sheet = Sheet {
            fast,
            baseline_before: Some(vec![]),
            ..Sheet::default()
        };
        let result = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
        assert!(matches!(result, Reply::Verify { checks, .. } if checks == passes));
        assert_eq!(sheet.is_own, own, "patient check {nr}");
        assert!(!sheet.meter.differential_pass);
        assert!(sheet.shared.is_none());
        assert!(mark.exists());
    }
    let mut sheet = Sheet {
        baseline_before: Some(vec![["bun:test".into(), "limit".into()]]),
        ..Sheet::default()
    };
    plan.recipe.checks = vec![vec!["sh".into(), "-c".into(), failure.into()]];
    let result = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
    assert!(matches!(result, Reply::Verify { checks: true, .. }));
    assert!(sheet.meter.differential_pass);
    assert!(!sheet.is_own);
    confirm_after_timeout(&mut sandbox, (&step, &plan, &snapshot), (&changed, failure))?;
    undone(&repo, case, failure)
}

fn confirm_after_timeout(
    sandbox: &mut Disposable,
    (step, plan, snapshot): (&Step, &Plan, &Snapshot),
    (changed, failure): (&str, &str),
) -> Result<()> {
    let dir = tempdir()?;
    let mut plan = plan.clone();
    let known = vec![["bun:test".into(), "limit".into()]];
    let cases = [
        (vec![], "exit 124", false, false, 4),
        (vec![], "exit 0", true, false, 4),
        (known, "exit 124", true, true, 3),
    ];
    for (nr, (before, third, passes, diff, trips)) in cases.into_iter().enumerate() {
        let one = dir.path().join(format!("first-{nr}"));
        let two = dir.path().join(format!("second-{nr}"));
        let cmd = format!(
            "{changed}; test -e '{0}' || {{ touch '{0}'; exit 124; }}; \
             test -e '{1}' || {{ touch '{1}'; {failure}; }}; {third}",
            one.display(),
            two.display()
        );
        plan.recipe.checks = vec![vec!["sh".into(), "-c".into(), cmd]];
        let mut sheet = Sheet {
            baseline_before: Some(before),
            ..Sheet::default()
        };
        let start = sandbox.trips;
        let result = check_sandbox(sandbox, step, &plan, snapshot, &mut sheet)?;
        assert!(matches!(result, Reply::Verify { checks, .. } if checks == passes));
        assert_eq!(sheet.meter.differential_pass, diff);
        assert_eq!(sandbox.trips - start, trips);
        assert!(!sheet.is_own);
        assert!(sheet.shared.is_none());
        assert!(sheet.known.values().any(Vec::is_empty));
        assert!(one.exists());
        assert!(two.exists());
    }
    Ok(())
}

fn undone(repo: &Repo, case: Sample, failure: &str) -> Result<()> {
    let fixed = case.source.replace(case.before, case.after);
    intent::commit(repo, case.path, Some(&fixed))?;
    hardening::switch_on(repo)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    plan.undo = Some(symbiote_engine::Undo {
        commit: plan.base.head.clone(),
    });
    plan.change_diff = None;
    plan.recipe.checks = vec![vec!["sh".into(), "-c".into(), failure.into()]];
    let snapshot = repo.snapshot(&plan)?;
    let mut step = candidate(&snapshot, case)?;
    let Step::Verify(fix) = &mut step else {
        unreachable!()
    };
    let mut test = edits(&[["range.test.ts", "", case.probe]]);
    test["test"] = json!("limit");
    test["invariant"] = json!("The lower number wins.");
    fix.edit = whole(snapshot.path(), test)?;
    let mut sandbox = Disposable::new(case)?;
    let mut sheet = Sheet {
        baseline_before: Some(vec![]),
        ..Sheet::default()
    };
    let result = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
    assert!(matches!(result, Reply::Verify { checks: false, .. }));
    assert!(!sheet.is_own);
    assert_eq!(sandbox.trips, 2);
    Ok(())
}

fn waits(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let id = first.ticket.id;
    assert_eq!(first.outcome, Outcome::Interrupted);
    assert_eq!(team.model.calls, 3, "blamed the writer for main");
    says_so(&repo, id)?;
    let trips = team.sandbox.trips;
    due(&repo)?;
    assert!(round(&repo, &mut team, false)?.is_none());
    assert_eq!(team.sandbox.trips, trips, "checked again on the same main");
    intent::commit(&repo, "notes.md", Some("Something else.\n"))?;
    due(&repo)?;
    let second = round(&repo, &mut team, false)?.context("never tried the newer main")?;
    assert_eq!(
        (second.ticket.id, second.outcome),
        (id, Outcome::Interrupted)
    );
    assert_eq!(second.ticket.base, repo.base()?);
    assert_eq!(team.sandbox.trips, trips + 4, "two drafts and main twice");
    due(&repo)?;
    assert!(round(&repo, &mut team, false)?.is_none());
    assert_eq!(
        team.sandbox.trips,
        trips + 4,
        "paid again for a broken main"
    );
    intent::commit(&repo, MARK, Some("mended\n"))?;
    due(&repo)?;
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    assert_eq!((last.ticket.id, last.outcome), (id, Outcome::Ready));
    assert_eq!(last.ticket.base, repo.base()?, "stayed on a broken main");
    assert_eq!(team.model.calls, 5, "wrote the repair again");
    assert_eq!(team.sandbox.trips, trips + 6, "took the old proof on trust");
    Ok(())
}

const RED_MS: u64 = 15 * 60 * 1000;
const STAMP: &str = "SELECT json_quote(at_ms) FROM baseline_seen WHERE instr(key, ' ') > 0";
const WAKE: &str = "UPDATE line SET after_ms = 0 WHERE kind = 'fix' AND state = 'waiting'";
const DEFERRED: &str = "SELECT json_array(run, after_ms) FROM line
    WHERE kind = 'fix' AND state = 'waiting' AND after_ms > 0
        AND body ->> '$.attempts.held' = 'Bun bun run typecheck' ORDER BY run";
const RELEASED: &str = "SELECT json_quote(run) FROM line
    WHERE kind = 'fix' AND state = 'waiting' AND after_ms = 0
        AND json_type(body, '$.attempts.held') = 'null' ORDER BY run";

fn expires(case: Sample, legacy: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let switch = tempdir()?;
    let green = switch.path().join("green");
    let red = switch.path().join("red");
    switch_checks(&repo, case.manifest, &green, &red)?;
    let base = repo.base()?;
    let mut team = Team {
        model: resume::AnyStage(case, "supported"),
        sandbox: Disposable::new(case)?,
    };
    let mut runs = vec![];
    let count = if legacy { 7 } else { 3 };
    for nr in 0..count {
        let mut bug = resume::found(case, None)?;
        let claim = bug.claim.as_mut().context("missing claim")?;
        claim.probe.push_str(&format!("\nconst variant = {nr}\n"));
        claim.severity = Some(symbiote_core::Severity::Critical);
        repo.add_row(&bug.draft())?;
        let held = round(&repo, &mut team, true)?.context("missing held fix")?;
        assert_eq!(held.outcome, Outcome::Interrupted);
        says_so(&repo, held.ticket.id)?;
        runs.push(held.ticket.id);
    }
    let age = "UPDATE baseline_seen SET at_ms = ?1 WHERE instr(key, ' ') > 0";
    if legacy {
        let forget = "DELETE FROM baseline_seen WHERE instr(key, ' ') > 0";
        assert_eq!(repo.write(forget, [])?, 1);
    } else {
        for _ in 0..2 {
            assert_eq!(repo.write(age, [now_ms()? - RED_MS])?, 1);
            still_red(&repo, &mut team, runs[0])?;
        }
        assert_eq!(repo.write(age, [now_ms()? - RED_MS])?, 1);
    }
    fs::write(green, "")?;
    assert_eq!(repo.write(WAKE, [])?, runs.len());
    if !legacy {
        let saved = checkpoint::Checkpoint::save(&repo, 0, &Held::new())?;
        let failure = "other.test.ts:\n(fail) unrelated\nRan 1 test across 1 file.\n";
        fs::write(&red, failure)?;
        canary(&saved, &mut team, &runs, true)?;
        fs::remove_file(red)?;
        canary(&saved, &mut team, &runs, false)?;
    }
    for nr in 0..runs.len() {
        let ready = round(&repo, &mut team, true)?.context("never resumed")?;
        assert_eq!(ready.outcome, Outcome::Ready);
        assert_eq!(ready.ticket.base, base);
        assert!(runs.contains(&ready.ticket.id));
        if nr == 0 {
            assert_eq!(ready.ticket.id, runs[0]);
            assert_eq!(repo.read::<u64>(RELEASED, [])?, runs[1..]);
            assert_eq!(repo.write(WAKE, [])?, if legacy { 6 } else { 2 });
            parallel(&repo, &mut team, &runs[1..])?;
        }
    }
    assert_eq!(repo.write(WAKE, [])?, 0);
    let approvals = repo.approvals()?;
    assert_eq!(approvals.len(), runs.len());
    let mut approved: Vec<_> = approvals.iter().filter_map(|row| row.run).collect();
    approved.sort_unstable();
    assert_eq!(approved, runs);
    assert!(repo.read::<u64>(STAMP, [])?.is_empty());
    Ok(())
}

fn switch_checks(repo: &Repo, path: &str, green: &Path, red: &Path) -> Result<()> {
    assert_ne!(green, red);
    assert!(!green.try_exists()?);
    assert!(!red.try_exists()?);
    let test = format!("test -f '{}' || exit 3", green.display());
    let suite = format!(
        "if test -f '{0}'; then cat '{0}'; exit 1; fi",
        red.display()
    );
    let mut manifest: Value = serde_json::from_str(LINTED)?;
    manifest["scripts"]["typecheck"] = json!(test);
    manifest["scripts"]["test"] = json!(suite);
    intent::commit(repo, path, Some(&manifest.to_string()))
}

fn canary(
    saved: &checkpoint::Checkpoint,
    team: &mut impl Workers,
    runs: &[u64],
    differential: bool,
) -> Result<()> {
    let dir = tempdir()?;
    let (repo, (_, mut held)) = saved.open(dir.path())?;
    let mut emit = |_| {};
    let mut controller = intent::controller(&repo, &mut emit);
    let task = controller
        .pick(&mut held, team.models())?
        .context("missing canary")?;
    assert_eq!(task.run, runs[0]);
    assert_eq!(task.resource().map(|r| r.0), Some(Slot::Verify));
    let before = repo.read::<(u64, u64)>(DEFERRED, [])?;
    assert_eq!(before.len(), 2);
    assert_eq!([before[0].0, before[1].0], runs[1..]);
    if !differential {
        let update = "UPDATE line SET body = json_set(body, '$.update', json('{}'))
            WHERE kind = 'bug' AND id = (SELECT record ->> '$.run.bug' FROM run WHERE id = ?1)";
        assert_eq!(repo.write(update, [runs[2]])?, 1);
    }
    assert!(controller.work(task, team)?.is_continue());
    let verify = "SELECT record FROM stage WHERE run = ?1 AND record ->> '$.action' = 'verify'";
    let stages = repo.read::<Value>(verify, [runs[0]])?;
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0]["result"], "passed");
    assert_eq!(
        stages[0]["meter"]["differential_pass"] == true,
        differential
    );
    let baseline = "SELECT json_quote(key) FROM baseline WHERE instr(key, ' ') > 0";
    assert!(repo.read::<String>(baseline, [])?.is_empty());
    assert!(repo.read::<u64>(STAMP, [])?.is_empty());
    let deferred = repo.read::<(u64, u64)>(DEFERRED, [])?;
    let released = repo.read::<u64>(RELEASED, [])?;
    if differential {
        assert_eq!(deferred, before);
        assert!(released.is_empty());
    } else {
        assert_eq!(deferred, [before[1]]);
        assert_eq!(released, [runs[1]]);
    }
    Ok(())
}

fn parallel(repo: &Repo, team: &mut impl Workers, peers: &[u64]) -> Result<()> {
    let mut controller = Controller {
        repo,
        options: Options {
            can_ask: false,
            checks: Some(true),
            ..options()
        },
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let mut tasks = vec![];
    assert!(matches!(peers.len(), 2 | 6));
    for _ in peers {
        let task = controller
            .pick(&mut held, team.models())?
            .context("missing peer")?;
        assert_eq!(task.resource().map(|r| r.0), Some(Slot::Verify));
        tasks.push(task);
    }
    assert_eq!(held.keys().copied().collect::<Vec<_>>(), peers);
    assert_eq!(tasks.len(), peers.len());
    for task in tasks {
        assert!(controller.work(task, team)?.is_continue());
    }
    Ok(())
}

fn still_red(repo: &Repo, team: &mut Team<resume::AnyStage, Disposable>, id: u64) -> Result<()> {
    let mut controller = Controller {
        repo,
        options: Options {
            flow: Some(Default::default()),
            can_ask: false,
            checks: Some(true),
            ..options()
        },
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let mut batch = Batch::new(false);
    let mut picks = vec![];
    assert_eq!(repo.write(WAKE, [])?, 3);
    let start = now_ms()?;
    let task = controller
        .pick(&mut held, team.models())?
        .context("no probe")?;
    let flow = controller
        .options
        .flow
        .take()
        .and_then(|cell| cell.into_inner());
    let flow = flow.context("missing flow")?;
    assert_eq!(flow.counts[Slot::Verify as usize], [1, 0]);
    assert_eq!(task.run, id);
    assert!(repo.read::<u64>(STAMP, [])?.is_empty());
    assert_eq!(repo.write(WAKE, [])?, 2);
    batch.start();
    picks.push(task);
    for _ in 0..2 {
        if let Some(other) = controller.pick(&mut held, team.models())? {
            batch.start();
            picks.push(other);
        }
    }
    let trips = team.sandbox.trips;
    for task in picks {
        let done = controller
            .work(task, team)?
            .break_value()
            .context("no hold")?;
        assert_eq!(done.outcome, Outcome::Interrupted);
        batch.finish(done.ticket.id, Some(done.outcome));
    }
    assert!(!batch.draining());
    assert_eq!(held.len(), 1);
    assert_eq!(team.sandbox.trips, trips + 4);
    let stamps = repo.read::<u64>(STAMP, [])?;
    assert_eq!(stamps.len(), 1);
    assert!(stamps[0] >= start);
    assert_eq!(repo.read::<(u64, u64)>(DEFERRED, [])?.len(), 3);
    assert!(repo.read::<u64>(RELEASED, [])?.is_empty());
    assert_eq!(repo.write(WAKE, [])?, 3);
    assert!(round(repo, team, false)?.is_none());
    assert_eq!(repo.read::<u64>(STAMP, [])?, stamps);
    assert_eq!(team.sandbox.trips, trips + 4);
    Ok(())
}

struct Expiring<'a, W>(&'a Repo, W, u64);

impl<W: Workers> Workers for Expiring<'_, W> {
    fn models(&self) -> &'static [&'static str] {
        self.1.models()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        if matches!(step, Step::Verify(_)) {
            let repo = self.0;
            assert_eq!(sheet.known, repo.known_on(plan)?);
            assert!(!sheet.known["bun run typecheck"].is_empty());
            let age = "UPDATE baseline_seen SET at_ms = 1 WHERE instr(key, ' ') > 0";
            assert_eq!(repo.write(age, [])?, 1);
            let mut controller = Controller {
                repo,
                options: Options {
                    can_ask: false,
                    checks: Some(true),
                    ..options()
                },
                emit: &mut |_| {},
            };
            let picked = controller.pick(&mut Held::new(), self.models())?;
            assert_eq!(picked.map(|task| task.run), Some(self.2));
            assert!(repo.known_on(plan)?.is_empty());
            assert!(repo.read::<u64>(STAMP, [])?.is_empty());
        }
        self.1.execute(step, plan, snapshot, sheet)
    }
}

fn loaded(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let first = round(&repo, &mut script(case)?, true)?.context("missing fix")?;
    assert_eq!(first.outcome, Outcome::Interrupted);
    let mut bug = resume::found(case, None)?;
    let claim = bug.claim.as_mut().context("missing claim")?;
    claim.probe.push_str("\nconst again = 1\n");
    claim.severity = Some(symbiote_core::Severity::Critical);
    repo.add_row(&bug.draft())?;
    let mut team = Expiring(&repo, script(case)?, first.ticket.id);
    team.1.model.calls = 1;
    let other = round(&repo, &mut team, true)?.context("missing other fix")?;
    assert_ne!(other.ticket.id, first.ticket.id);
    assert_eq!(other.outcome, Outcome::Interrupted);
    says_so(&repo, other.ticket.id)?;
    let red = "SELECT json_quote(key) FROM baseline WHERE instr(key, ' ') > 0";
    assert!(repo.read::<String>(red, [])?.is_empty());
    assert!(repo.read::<u64>(STAMP, [])?.is_empty());
    Ok(())
}

fn held_pile(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let member = repo.last_run()?;
    let first = round(&repo, &mut script(case)?, true)?.context("no lead")?;
    let lead = first.ticket.id;
    assert_ne!(lead, member);
    assert_eq!(first.outcome, Outcome::Interrupted);
    let proof = "SELECT json_quote(state) FROM line WHERE kind = 'proof' AND run = ?1";
    assert_eq!(repo.read::<String>(proof, [lead])?, ["taken"]);
    assert_eq!(repo.read::<String>(proof, [member])?, ["waiting"]);
    let held = repo.piles()?;
    assert!(!held.chunks.contains_key(&lead));
    let mut visible = held.piles.iter().flat_map(|pile| &pile.bugs);
    assert!(!visible.any(|bug| bug.run == member));
    let update = "INSERT INTO line (kind, words, body, same, added_by)
        VALUES ('bug', 'upgrade', json_object('claim', json('{}'),
            'update', json_object('manifest', ?1)), 'upgrade', 'agent')";
    assert_eq!(repo.write(update, [case.path])?, 1);
    let offered = repo.offered(later()?)?;
    assert!(
        offered
            .iter()
            .any(|row| row.kind == Kind::Bug && row.run.is_none())
    );
    assert!(offered.iter().all(|row| row.run != Some(member)));
    let take = "UPDATE line SET state = 'taken' WHERE run = ?1 AND kind = 'fix'";
    assert_eq!(repo.write(take, [lead])?, 1);
    assert_eq!(repo.piles()?.chunks[&lead], [lead, member]);
    assert!(
        repo.offered(later()?)?
            .iter()
            .all(|row| row.kind != Kind::Bug)
    );
    Ok(())
}

struct Dropped<'a, W>(&'a mut W);

impl<W: Workers> Workers for Dropped<'_, W> {
    fn models(&self) -> &'static [&'static str] {
        self.0.models()
    }

    fn execute(
        &mut self,
        step: &Step,
        plan: &Plan,
        snapshot: &Snapshot,
        sheet: &mut Sheet,
    ) -> Result<Reply> {
        let reply = self.0.execute(step, plan, snapshot, sheet)?;
        ensure!(!matches!(step, Step::Repair(_)), "interrupted");
        Ok(reply)
    }
}

struct Busy<'a>(&'a Repo, script::Script);

impl Model for Busy<'_> {
    fn need(&self) -> f64 {
        self.1.need()
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        if self.1.calls != 2 {
            return self.1.complete(input);
        }
        let (locked, wait) = std::sync::mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                self.0.store().change(|_| {
                    locked.send(())?;
                    std::thread::sleep(Duration::from_secs(11));
                    Ok(())
                })
            });
            wait.recv_timeout(Duration::from_secs(5))?;
            let reply = self.1.complete(input);
            writer.join().expect("writer stopped")?;
            reply
        })
    }
}

fn answered(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    pair::waiting(&repo, case)?;
    let mut team = Team {
        model: Busy(&repo, script::Script::new(case)),
        sandbox: Disposable::new(case)?,
    };
    let first = round(&repo, &mut Dropped(&mut team), true)?.context("missing round")?;
    assert_eq!(first.outcome, Outcome::Interrupted);
    assert_eq!(team.model.1.calls, 3, "no answer to keep");
    intent::commit(&repo, "notes.md", Some("Something else.\n"))?;
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'proof' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [])?, 2, "lost a waiting proof");
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    let id = first.ticket.id;
    assert_eq!((last.ticket.id, last.outcome), (id, Outcome::Ready));
    assert_eq!(last.ticket.base, repo.base()?, "checked on an old main");
    assert_eq!(team.model.1.calls, 5, "paid twice for one draft");
    Ok(())
}

fn beside(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let hunts = "UPDATE line SET added_by = ?1 WHERE kind = 'files' AND state = 'waiting'";
    for (by, is_open) in [("symbiote", false), ("agent", true)] {
        let place = tempdir()?;
        let near = rebase::duplicate(&repo.root, place.path())?;
        assert_eq!(near.write(hunts, [by])?, 1);
        let mut controller = Controller {
            repo: &near,
            options: options(),
            emit: &mut |_| {},
        };
        let hunt = controller.pick(&mut Held::new(), team.models())?;
        assert_eq!(hunt.is_some(), is_open, "asked by {by}");
    }
    let other = Sample {
        probe: Box::leak(format!("{}\nconst again = 1\n", case.probe).into_boxed_str()),
        ..case
    };
    let mut bug = resume::found(other, None)?;
    let claim = bug.claim.as_mut().context("no claim")?;
    claim.severity = Some(symbiote_core::Severity::Critical);
    repo.add_row(&bug.draft())?;
    let mut team = script::script(other)?;
    team.model.calls = 1;
    let next = round(&repo, &mut team, true)?;
    let next = next.context("held back by a waiting repair")?;
    assert_ne!(next.ticket.id, first.ticket.id);
    assert_eq!(team.model.calls, 3, "no draft of its own");
    Ok(())
}

pub(super) fn more_fixes(repo: &Repo, id: u64, count: u64) -> Result<()> {
    assert!((1..=HELD).contains(&count));
    let last = repo.last_run()?;
    assert!((1..=last).contains(&id));
    for nr in 1..=count {
        let offset = last - id + nr;
        let run = "INSERT INTO run (id, record, proof, written)
            SELECT id + ?2, json_set(record, '$.run.id', id + ?2), proof,
                (SELECT max(written) + 1 FROM run)
            FROM run WHERE id = ?1";
        let fix = "INSERT INTO line (kind, parent, words, body, same, added_by, after_ms, run)
            SELECT kind, parent, words, body, same || ?2, added_by, after_ms, run + ?2
            FROM line WHERE kind = 'fix' AND run = ?1";
        for copy in [run, fix] {
            assert_eq!(repo.write(copy, (id, offset))?, 1);
        }
    }
    Ok(())
}

fn crowded(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    let id = first.ticket.id;
    more_fixes(&repo, id, HELD)?;
    intent::commit(&repo, "other.ts", Some("export const other = 1\n"))?;
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let new = controller.pick(&mut held, team.models())?;
    let new = new.context("held repairs stop all new work")?;
    assert!(new.run > id + HELD, "took a repair that waits for main");
    intent::commit(&repo, MARK, Some("mended\n"))?;
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'fix'";
    assert_eq!(repo.write(sql, [])? as u64, HELD + 1);
    let another = "UPDATE line SET body = json_set(body, '$.attempts.held', 'Bun bun test')
        WHERE kind = 'fix' AND run > ?1";
    assert_eq!(repo.write(another, [id + HELD - 2])?, 2);
    controller.options.flow = Some(Default::default());
    let woken = controller.pick(&mut held, team.models())?;
    assert_eq!(woken.map(|task| task.run), Some(id), "lost a held repair");
    let sample = controller.options.flow.and_then(|cell| cell.into_inner());
    let flow = sample.context("missing probe pressure")?;
    assert_eq!(flow.counts[Slot::Verify as usize], [2, 0]);
    assert_eq!(flow.held, HELD as usize - 1);
    Ok(())
}

fn gone(case: Sample, above: &str, mark: &str) -> Result<(tempfile::TempDir, Repo)> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    intent::commit(&repo, MARK, Some("broken\n"))?;
    pair::waiting(&repo, case)?;
    let mut team = script::script(case)?;
    let first = round(&repo, &mut team, true)?.context("missing round")?;
    assert_eq!(first.outcome, Outcome::Interrupted);
    let fixed = format!("{above}{}", case.source);
    intent::commit(&repo, case.path, Some(&fixed))?;
    intent::commit(&repo, MARK, Some(mark))?;
    due(&repo)?;
    let last = round(&repo, &mut team, true)?.context("lost the repair")?;
    assert_eq!(
        (last.ticket.id, last.outcome),
        (first.ticket.id, Outcome::Stale)
    );
    assert_eq!(team.model.calls, 3, "asked for a fix of a fixed bug");
    let fix = repo.rows(Some(Kind::Fix), None)?.remove(0);
    assert_eq!(fix.outcome, Some(Outcome::Stale));
    Ok((dir, repo))
}

fn round(
    repo: &Repo,
    team: &mut impl Workers,
    can_ask: bool,
) -> Result<Option<symbiote_engine::Record>> {
    let mut controller = Controller {
        repo,
        options: Options {
            can_ask,
            ..options()
        },
        emit: &mut |_| {},
    };
    controller.round(team)
}

fn says_so(repo: &Repo, id: u64) -> Result<()> {
    let run = repo.inspect(id, false)?;
    let tried = run["prior_attempts"].as_array().context("no attempts")?;
    let last = &tried.last().context("no check")?["meter"];
    assert_eq!(last["reason"], "broken_base");
    let why = last["summary"].as_str().context("no reason")?;
    assert!(why.starts_with("Waits for a newer main"), "{why}");
    assert!(why.contains("bun run typecheck"), "{why}");
    Ok(())
}

fn due(repo: &Repo) -> Result<()> {
    let sql = "UPDATE line SET after_ms = 0 WHERE kind = 'fix' AND state = 'waiting'";
    assert_eq!(repo.write(sql, [])?, 1, "lost the waiting fix");
    assert_eq!(repo.rows(Some(Kind::Fix), None)?.len(), 1);
    Ok(())
}

struct PatientOnly {
    inner: Disposable,
    calls: usize,
}

impl Sandbox for PatientOnly {
    fn machine(&self) -> &dyn Machine {
        self.inner.machine()
    }

    fn run(&mut self, plan: &Plan, root: &Path) -> Result<Vec<u8>> {
        assert!(!plan.target.is_empty());
        assert!(root.is_absolute());
        let runner = fixture_text(root.join(RUNNER))?;
        if runner.contains(r#"\"suite\":true"#) {
            self.calls += 1;
            if !plan.recipe.is_patient {
                let passed = json!({
                    "code": 0,
                    "output": "bun test v1.3.5\n(pass) limit\n 1 pass\n 0 fail\n 3 expect() calls\n"
                });
                let result = json!({
                    "checks": false,
                    "suite_only_fail": false,
                    "probes": [passed, passed, passed],
                    "extra": [],
                    "timings": [{"phase": "check", "index": 0, "code": 1, "duration_ms": 10}],
                    "guards": [],
                    "check_diagnostic": "timed out on a busy machine",
                    "failed_tests": [],
                });
                return Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes());
            }
        }
        self.inner.run(plan, root)
    }
}

fn patient_only(case: Sample) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let mut plan = repo.plan(repo.discover(Some(case.runtime))?, case.runtime)?;
    plan.recipe.checks = vec![vec!["sh".into(), "-c".into(), "true".into()]];
    let snapshot = repo.snapshot(&plan)?;
    let step = candidate(&snapshot, case)?;
    let mut sandbox = PatientOnly {
        inner: Disposable::new(case)?,
        calls: 0,
    };
    let mut sheet = Sheet {
        fast: true,
        ..Sheet::default()
    };
    let reply = check_sandbox(&mut sandbox, &step, &plan, &snapshot, &mut sheet)?;
    assert!(matches!(reply, Reply::Verify { checks: true, .. }));
    assert_eq!(sandbox.calls, 2);
    assert!(sheet.shared.is_none());
    assert!(sheet.known.is_empty());
    assert!(sheet.fresh.is_empty());
    assert!(!sheet.meter.differential_pass);
    assert!(
        sheet
            .meter
            .summary
            .as_deref()
            .is_some_and(|text| text.contains("passed when it ran again"))
    );
    Ok(())
}
