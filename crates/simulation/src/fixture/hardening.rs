use super::*;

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
    let test_slot = plan
        .context
        .iter()
        .position(|p| p == "range.test.ts")
        .context("missing test slot")?;
    let weakened = symbiote_core::Edit {
        invariant: None,
        before: "Math.max".into(),
        after: "Math.min".into(),
        companions: vec![],
        additional: vec![],
        files: vec![symbiote_core::FileEdit {
            catalog_slot: test_slot,
            before: "expect(clampToMaximum(5, 5)).toBe(5)".into(),
            after: "expect(clampToMaximum(5, 5)).toBeDefined()".into(),
        }],
    };
    assert!(
        snapshot.patched(&plan, &weakened).is_none(),
        "weakening hardening edit was accepted"
    );

    Ok(())
}

struct HardenModel {
    turn: usize,
    probe: String,
}

impl Model for HardenModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let catalog = payload["catalog"].as_array().context("missing catalog")?;
            let slot_of = |name: &str| {
                catalog
                    .iter()
                    .find(|e| e[1] == name)
                    .and_then(|e| e[0].as_u64())
            };
            let test_slot = slot_of("range.test.ts").context("missing test slot")?;
            let spec_slot = slot_of("spec/invariant.txt").context("missing spec slot")?;
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => json!({"finding":{"title":"upper bound","probe":self.probe}}),
                1 | 2 | 5 | 6 => json!({"approve":true,"reason":"supported"}),
                3 => json!({
                    "before": "Math.max",
                    "after": "Math.min",
                    "files": [
                        {
                            "catalog_slot": test_slot,
                            "before": "expect(clampToMaximum(5, 5)).toBe(5)",
                            "after": "expect(clampToMaximum(5, 5)).toBe(5)\n  expect(1).toBe(1)"
                        }
                    ]
                }),
                4 => {
                    let diag = payload["correction"]["check_diagnostic"]
                        .as_str()
                        .unwrap_or("");
                    assert!(q["model"] == "glm-5.3");
                    assert!(
                        diag.contains("reverted"),
                        "missing mutant-kill rejection diagnostic: {}",
                        payload["correction"]
                    );
                    json!({
                        "before": "Math.max",
                        "after": "Math.min",
                        "files": [
                            {
                                "catalog_slot": test_slot,
                                "before": "expect(clampToMaximum(5, 5)).toBe(5)",
                                "after": "expect(clampToMaximum(5, 5)).toBe(5)\n  \
                                    expect(clampToMaximum(20, 10)).toBe(10)"
                            },
                            {
                                "catalog_slot": spec_slot,
                                "before": "INVARIANT: base",
                                "after": "INVARIANT: base\nINVARIANT: clamp_min"
                            }
                        ]
                    })
                }
                _ => bail!("unexpected hardening turn {turn}"),
            };
            Ok(response(answer))
        })
    }
}
