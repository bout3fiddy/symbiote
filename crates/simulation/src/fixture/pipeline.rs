use super::*;

pub(super) fn pipelining_and_recovery_replay() -> Result<()> {
    let dir = tempdir()?;
    let run_git = |args: &[&str]| -> Result<()> {
        process::run(
            process::tool("git", |git| git.args(args).current_dir(dir.path())),
            vec![],
            4096,
            30,
        )?;
        Ok(())
    };
    run_git(&["init", "-q", "-b", "main"])?;
    run_git(&["config", "user.name", "Sim"])?;
    run_git(&["config", "user.email", "sim@example.test"])?;
    let repo = Repo::open(dir.path())?;

    install_project(&repo)?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan_for_target(inv, Runtime::Bun, "view.tsx", None, None)?;
    assert!(
        plan.companions.iter().any(|c| c.path == "helper.ts"),
        "plan_for_target missed static local import companion: {:?}",
        plan.companions
    );
    let snap = repo.snapshot(&plan)?;
    assert!(snap.neighbor_path.as_deref() == Some("view.test.ts"));
    for (path, text) in rules() {
        let is_whole = snap.repo_docs.contains(&(path.to_owned(), text));
        assert!(is_whole, "the writer doesn't see all of {path}");
    }
    let indented = "    return limit(n, max)";
    let fix = ["view.tsx", "return limit(n, max + 1)", indented];
    let weaker = ["view.test.ts", "toBe(2)", "toBeDefined()"];
    let refused = snap.try_patched(&plan, &whole(snap.path(), edits(&[fix, weaker]))?);
    let why = refused.err().context("a test was open for editing")?;
    assert!(why.contains("view.test.ts is not an editable"), "{why}");
    let part = serde_json::from_value(edits(&[fix]))?;
    let why = snap.try_patched(&plan, &part).err();
    let why = why.context("an edit within a line fits elsewhere too")?;
    assert!(why.contains("not found"), "{why}");

    check_recovery(&plan, &snap)
}

fn rules() -> [(&'static str, String); 2] {
    let house = "Keep functions short.\n".repeat(256);
    let style = "Keep lines short.\n".repeat(224);
    assert!(house.len() > 5 * 1024 && style.len() < 5 * 1024);
    assert!(house.len() + style.len() > 9 * 1024);
    [("AGENTS.md", house), ("TIGER_STYLE.md", style)]
}

fn install_project(repo: &Repo) -> Result<()> {
    fs::write(
        repo.root.join("package.json"),
        "{\"name\":\"pipe\",\"scripts\":{\"test\":\"bun test\"}}\n",
    )?;
    for (path, text) in rules() {
        fs::write(repo.root.join(path), text)?;
    }
    fs::write(
        repo.root.join("helper.ts"),
        "export const limit = (n: number, max: number) => (n > max ? max : n)\n",
    )?;
    fs::write(
        repo.root.join("view.tsx"),
        "import { limit } from './helper'\n\
            export const render = (n: number, max: number) => {\n    \
            return limit(n, max + 1)\n}\n",
    )?;
    fs::write(
        repo.root.join("view.test.ts"),
        "import { test, expect } from 'bun:test'\n\
            import { render } from './view'\n\
            test('ok', () => expect(render(2, 5)).toBe(2))\n",
    )?;
    repo.git(&["add", "."])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "init"])?;
    fs::create_dir_all(&repo.state_dir)?;
    fs::write(
        repo.state_dir.join("policy.json"),
        serde_json::to_vec(&json!({"max_files": 4}))?,
    )?;

    Ok(())
}

fn check_recovery(plan: &Plan, snap: &Snapshot) -> Result<()> {
    let model = RecoveryModel {
        saw_low_recovery: false,
        saw_repo_docs: false,
        judge_calls: 0,
    };
    let mut sheet = symbiote_engine::Sheet::default();
    let proof = symbiote_core::Proof {
        claim: symbiote_core::Claim {
            title: "off by one".into(),
            probe: "import { test, expect } from 'bun:test'\n\
                import { render } from './view'\n\
                test('b', () => expect(render(6, 5)).toBe(5))\n"
                .into(),
            existing: None,
            kind: None,
            severity: None,
            claim: None,
            evidence: None,
            fix: None,
        },
        failure: "b: expect(received).toBe(expected) | Expected: 5 | Received: 6".into(),
        judge_reasons: vec![],
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let mut team = Team {
        model,
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    };
    let reply = team.execute(&symbiote_core::Step::Judge(proof), plan, snap, &mut sheet)?;
    assert!(reply == symbiote_core::Reply::Judge(true));
    assert!(team.model.saw_low_recovery);
    assert_eq!(json!(sheet.meter.effort), "high");
    assert_eq!(json!(sheet.meter.calls[0].effort), "high");
    assert_ne!(
        sheet.meter.calls.last().context("missing call")?.effort,
        sheet.meter.effort
    );
    assert!(
        team.model.saw_repo_docs,
        "recovery/rollover check failed: reply={reply:?} low={} docs={}",
        team.model.saw_low_recovery, team.model.saw_repo_docs
    );

    Ok(())
}

struct RecoveryModel {
    saw_low_recovery: bool,
    saw_repo_docs: bool,
    judge_calls: usize,
}

impl Model for RecoveryModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let prefix = q["messages"][1]["content"].as_str().unwrap_or("");
            if prefix.contains("repo_docs") && prefix.contains("AGENTS.md") {
                self.saw_repo_docs = true;
            }
            let stage = q["messages"][2]["content"].as_str().unwrap_or("");
            let usage = json!({"input_tokens":10,"output_tokens":5});
            if stage.contains("SKEPTICAL REFUTATION") {
                self.judge_calls += 1;
                let last = q["messages"]
                    .as_array()
                    .and_then(|all| all.last())
                    .and_then(|message| message["content"].as_str())
                    .unwrap_or("");
                if self.judge_calls <= 3 {
                    assert!(!last.contains("out of turns"), "gave up reading too early");
                    return Ok(metered_response(json!({"command":9999}), usage));
                }
                if self.judge_calls == 4 {
                    assert!(last.contains("out of turns"), "endless failed reads");
                    let message =
                        "Based on view.tsx line 3, max + 1 exceeds the cap so this is supported.";
                    return Ok(json!({
                    "usage":usage,
                    "choices":[{"finish_reason":"stop","message":{"content":message}}]
                    }));
                }
                if self.judge_calls == 5 {
                    assert!(last.contains("Parser: expected value"), "no parse error");
                    if matches!(
                        q["reasoning_effort"].as_str(),
                        Some("none" | "minimal" | "low")
                    ) {
                        self.saw_low_recovery = true;
                    }

                    return Ok(metered_response(
                        json!({"approve":true,"reason":"supported","effort":"high"}),
                        usage,
                    ));
                }
                return Ok(metered_response(
                    json!({
                        "approve": true,
                        "reason": "supported",
                        "summary": "confirmed"
                    }),
                    usage,
                ));
            }
            bail!("unexpected stage")
        })
    }
}
