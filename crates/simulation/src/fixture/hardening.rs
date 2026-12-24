use super::*;
use symbiote_providers::catalog::ERGO;

const FIX: [&str; 3] = ["range.ts", "Math.max", "Math.min"];
const TEST: &str = "range.test.ts";
const EQUAL: &str = "expect(clampToMaximum(5, 5)).toBe(5)";

pub(super) fn retain_regression_replay(runtime: Runtime) -> Result<()> {
    let case = sample(runtime);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(&policy, r#"{"retain_regression":true}"#)?;
    repo.policy(Some(&policy))?;
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(runtime),
            ..options()
        },
        emit: &mut |_| {},
    };
    let run = ctl
        .round(&mut script(case)?)?
        .context("missing retained run")?;
    assert!(
        run.outcome == Outcome::Ready,
        "retain_regression failed on {runtime:?}: {:?}",
        run.outcome
    );
    let review = repo.review(run.ticket.id)?;
    let files = review["files"].as_array().context("missing files")?;
    assert!(files.len() == 2);
    assert!(
        files
            .iter()
            .any(|f| f.as_str().is_some_and(|s| s.contains("_regression_"))),
        "missing retained regression test on {runtime:?}: {files:?}"
    );
    Ok(())
}

pub(super) fn hardening_replay() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    install_checks(&repo)?;
    reject_weakened(&repo)?;
    let mut team = Team {
        model: HardenModel {
            turn: 0,
            probe: case.probe.into(),
        },
        sandbox: Disposable::new(case)?,
    };
    let mut ctl = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing hardening run")?;
    assert!(run.outcome == Outcome::Ready);
    assert!(
        team.model.turn == 7,
        "hardening replay failed: {:?} turns={}",
        run.outcome,
        team.model.turn
    );
    let review = repo.review(run.ticket.id)?;
    let files = review["files"].as_array().context("missing files")?;
    assert!(files.len() == 3);
    assert!(files.iter().any(|f| f == "range.ts"));
    assert!(files.iter().any(|f| f == "range.test.ts"));
    assert!(
        files.iter().any(|f| f == "spec/invariant.txt"),
        "hardening files missing from review bundle: {files:?}"
    );
    Ok(())
}

fn install_checks(repo: &Repo) -> Result<()> {
    fs::write(
        repo.root.join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\ntest('equal', () => \
            {\n  expect(clampToMaximum(5, 5)).toBe(5)\n})\n",
    )?;
    fs::create_dir_all(repo.root.join("spec"))?;
    fs::write(repo.root.join("spec/invariant.txt"), "INVARIANT: base\n")?;
    fs::write(
        repo.root.join("check_spec.py"),
        "from pathlib import Path\n\
            spec = Path('spec/invariant.txt').read_text()\n\
            src = Path('range.ts').read_text()\n\
            if 'INVARIANT: clamp_min' in spec and 'Math.min' not in \
            src:\n    raise SystemExit(1)\n",
    )?;
    repo.git(&[
        "add",
        "range.test.ts",
        "spec/invariant.txt",
        "check_spec.py",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "hardening"])?;
    let policy = repo.root.join(".git/policy.json");
    fs::write(
        &policy,
        serde_json::to_vec(&json!({
            "max_files": 4,
            "exclude": ["check_spec.py"],
            "hardening_paths": ["spec/"],
            "mutation_verify": ["python3", "check_spec.py"]
        }))?,
    )?;
    repo.policy(Some(&policy))?;

    Ok(())
}

fn reject_weakened(repo: &Repo) -> Result<()> {
    let plan = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)?;
    let snapshot = repo.snapshot(&plan)?;
    let weaker = "expect(clampToMaximum(5, 5)).toBeDefined()";
    let skipped = format!("expect(clampToMaximum(20, 10)).toBe(10)\n  return\n  {EQUAL}");
    for after in [weaker, &skipped] {
        let edit = serde_json::from_value(edits(&[FIX, [TEST, EQUAL, after]]))?;
        assert!(
            snapshot.patched(&plan, &edit).is_none(),
            "weakening hardening edit was accepted: {after}"
        );
    }

    Ok(())
}

struct HardenModel {
    turn: usize,
    probe: String,
}

impl Model for HardenModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => json!({"finding":{"title":"upper bound","probe":self.probe}}),
                1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                3 => {
                    let idle = format!("{EQUAL}\n  expect(1).toBe(1)");
                    edits(&[FIX, [TEST, EQUAL, &idle]])
                }
                4 => {
                    repairs::corrected(&q, ERGO, "expect(1).toBe(1)", "reverted")?;
                    let bound = format!("{EQUAL}\n  expect(clampToMaximum(20, 10)).toBe(10)");
                    let spec = "INVARIANT: base\nINVARIANT: clamp_min";
                    edits(&[
                        FIX,
                        [TEST, EQUAL, &bound],
                        ["spec/invariant.txt", "INVARIANT: base", spec],
                    ])
                }
                _ => bail!("unexpected hardening turn {turn}"),
            };
            Ok(response(answer))
        })
    }
}
