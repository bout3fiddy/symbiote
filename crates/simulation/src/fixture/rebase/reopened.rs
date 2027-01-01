use super::*;

pub(super) fn split_red_main(case: Sample, automatic: bool, checked: bool) -> Result<()> {
    use symbiote_core::schedule::Reach;

    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    crate::delivery::preflight(&repo)?;
    if !automatic {
        project::local_policy(&repo)?;
    } else if !checked {
        project::install(&repo, "echo verified")?;
        let mut policy = repo.github_policy()?;
        policy.checks.clear();
        let file = repo.state_dir.join("github.json");
        fs::write(file, serde_json::to_vec(&policy)?)?;
    }
    pair::waiting(&repo, case)?;
    let run = intent::controller(&repo, &mut |_| {})
        .round(&mut script(case)?)?
        .context("missing candidate")?;
    assert_eq!(run.outcome, Outcome::Ready);
    let id = run.ticket.id;
    let mut host = MemHost::at(repo.base()?.head);
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    if !automatic {
        deliver(&repo, id, &mut host, &mut probe)?;
    }
    advance_red_neighbor(&repo, case)?;
    host.main = repo.base()?.head;
    assert_eq!(
        deliver(&repo, id, &mut host, &mut probe)?["pending"]["phase"],
        "preparing"
    );
    require_review(&repo, id)?;
    let mut last = Value::Null;
    for _ in 0..SETTLE_STEPS_MAX {
        last = deliver(&repo, id, &mut host, &mut probe)?;
        if last["outcome"].is_string() {
            break;
        }
    }
    let fast = automatic && checked;
    assert_eq!(probe.verify_fast, Some(fast));
    assert_eq!(probe.inner.sandbox.reaches.contains(&Reach::Whole), !fast);
    if fast {
        assert!(probe.inner.sandbox.reaches.contains(&Reach::Named));
        assert_eq!(last["outcome"], "landed");
        assert_eq!(host.merges, 1);
        assert_eq!(probe.dispatches, 3);
        assert_eq!(probe.verify_calls, 1);
        let report = repo.report(1)?;
        assert_eq!(report["stages"]["prove"]["attempts"], 2);
        assert_eq!(report["stages"]["verify"]["attempts"], 2);
        assert_eq!(report["stages"]["review"]["attempts"], 2);
    } else {
        assert!(last["pending"].is_object());
        assert_eq!(host.merges, 0);
        let tried = &repo.inspect(id, false)?["prior_attempts"];
        assert!(tried.to_string().contains("checks_failed"));
    }
    Ok(())
}

fn advance_red_neighbor(repo: &Repo, case: Sample) -> Result<()> {
    assert_eq!(case.runtime, Runtime::Bun);
    assert_eq!(case.path, "range.ts");
    fs::write(
        repo.root.join("package.json"),
        r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
    )?;
    fs::write(
        repo.root.join("other.test.ts"),
        "import { test, expect } from 'bun:test'\n\
        test('pre-existing failure', () => expect(1).toBe(2))\n",
    )?;
    fs::write(
        repo.root.join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
        import { clampToMaximum } from './range'\n\
        test('in range', () => expect(clampToMaximum(5, 10)).toBe(5))\n",
    )?;
    fs::write(
        repo.root.join("range.ts"),
        format!("export const unrelated = 1\n{}", case.source),
    )?;
    repo.git(&[
        "add",
        "package.json",
        "other.test.ts",
        "range.test.ts",
        "range.ts",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "red main"])?;
    Ok(())
}

pub(super) fn red_main(repo: &Repo, id: u64, case: Sample) -> Result<()> {
    let mut host = MemHost {
        main: repo.base()?.head,
        denied: true,
        ..Default::default()
    };
    let mut idle = RebaseProbe::new(case, Verdict::Approve)?;
    host.told.insert(host.main.clone(), Gate::Failed);
    for own in [Gate::Running, Gate::Passed, Gate::Failed] {
        host.branch_running = own == Gate::Running;
        host.red = own == Gate::Failed;
        for _ in 0..SETTLE_STEPS_MAX {
            let step = deliver(repo, id, &mut host, &mut idle)?;
            let is_waiting = step["pending"].is_object() && host.merges == 0;
            assert!(is_waiting, "ended by a red main, {own:?}: {step}");
        }
    }
    let held = repo.deliveries()?.pop().context("lost a waiting fix")?;
    let held = json!(held.approval()?);
    assert_eq!(held["base"], host.main);
    assert_eq!(held["tries"], 0, "blamed for a broken main");
    assert_eq!(host.rerun.as_ref(), Some(&host.main), "left main red");
    let tried = &repo.inspect(id, false)?["prior_attempts"];
    assert_eq!(
        (resume::told(tried), host.published.len()),
        (
            json!([["prove", "reproduced"], ["verify", "checks_failed"]]),
            1
        )
    );
    fs::write(
        repo.root.join("other.test.ts"),
        "import { test, expect } from 'bun:test'\n\
        test('pre-existing failure', () => expect(2).toBe(2))\n",
    )?;
    repo.git(&["add", "other.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "clean suite"])?;
    host.main = repo.base()?.head;
    host.red = false;
    let probe = settle(repo, id, case, &mut host)?;
    assert_eq!(probe.inner.model.reviews, 0);
    Ok(())
}

pub(super) fn settle(
    repo: &Repo,
    id: u64,
    case: Sample,
    host: &mut MemHost,
) -> Result<RebaseProbe> {
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    for _ in 0..SETTLE_STEPS_MAX {
        let step = deliver(repo, id, host, &mut probe)?;
        if step["outcome"] == "landed" {
            assert_eq!(probe.verify_calls, 1);
            assert_eq!(probe.verify_fast, Some(true));
            assert_eq!(host.merges, 1);
            assert!(repo.deliveries()?.is_empty());
            return Ok(probe);
        }
        assert!(step["pending"].is_object(), "waiting fix was lost: {step}");
    }
    bail!("waiting fix never landed")
}

pub(super) fn check_reopened(repo: &Repo, id: u64) -> Result<()> {
    assert!(repo.deliveries()?.is_empty());
    let run = repo.inspect(id, false)?;
    let bugs = open_bugs(repo, true)?;
    let mut bugs = bugs.iter().map(|bug| bug.id);
    assert!(
        bugs.any(|bug| run["run"]["bug"] == bug),
        "proven bug was lost"
    );
    Ok(())
}

pub(super) fn displaced(repo: &Repo, case: Sample, id: u64) -> Result<()> {
    let moved = Sample {
        before: "n > limit",
        after: "n < limit",
        ..case
    };
    let bug = repo.inspect(id, false)?["run"]["bug"].clone();
    assert!(bug.is_number());
    for (now, next) in [(moved, case), (case, moved), (moved, case)] {
        let run = redone::round(repo, now, now.fix(), false)?;
        assert_eq!(run.ticket.base, repo.base()?);
        assert_eq!(json!(run.ticket.bug), bug, "lost the bug after a move");
        if now == case {
            advance(repo, case, Change::Conflict)?;
            let dir = tempdir()?;
            let spent = duplicate(&repo.root, dir.path())?;
            tested::exhaust(&spent, id)?;
            exhausted(&spent, run.ticket.id, now)?;
        } else {
            intent::commit(repo, next.path, Some(next.source))?;
        }
        let mut probe = RebaseProbe::new(now, Verdict::Approve)?;
        assert_eq!(
            super::settle(repo, run.ticket.id, &mut probe)?,
            ("stale".into(), 0)
        );
        check_reopened(repo, run.ticket.id)?;
    }
    let mut team = redone::team(case, case.fix(), false)?;
    let mut emit = |_| {};
    let mut ctl = intent::controller(repo, &mut emit);
    let run = ctl.continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(repo, held)
    })?;
    let run = run.context("missing final draft")?;
    assert_eq!(json!(run.ticket.bug), bug);
    let dir = tempdir()?;
    let spent = duplicate(&repo.root, dir.path())?;
    advance(&spent, case, Change::Conflict)?;
    exhausted(&spent, run.ticket.id, case)?;
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    assert_eq!(
        super::settle(repo, run.ticket.id, &mut probe)?,
        ("landed".into(), 1)
    );
    Ok(())
}

fn exhausted(repo: &Repo, id: u64, case: Sample) -> Result<()> {
    let mut probe = RebaseProbe::new(case, Verdict::Approve)?;
    assert_eq!(super::settle(repo, id, &mut probe)?, ("stale".into(), 0));
    assert!(open_bugs(repo, true)?.is_empty(), "kept returning a fix");
    Ok(())
}

pub(super) fn told_why(repo: &Repo, case: Sample, expected: &[&str]) -> Result<()> {
    let mut team = Team {
        model: Heeder {
            case,
            expected,
            is_told: false,
        },
        sandbox: Disposable::new(case)?,
    };
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = controller.continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(repo, held)
    })?;
    let run = run.context("missing round")?;
    assert_eq!(run.outcome, Outcome::Ready);
    assert!(team.model.is_told, "nobody mended the refused fix");
    Ok(())
}

struct Heeder<'a> {
    expected: &'a [&'a str],
    case: Sample,
    is_told: bool,
}

impl Model for Heeder<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            if self.is_told {
                let yes = json!({"approve":true,"reason":"supported"});
                return Ok(response(pair::answer(&payload, yes)));
            }
            let told = payload["correction"]["earlier_failures"].to_string();
            for detail in self.expected {
                assert!(told.contains(detail), "lost {detail}: {told}");
            }
            self.is_told = true;
            Ok(response(pair::answer(&payload, self.case.fix())))
        })
    }
}
