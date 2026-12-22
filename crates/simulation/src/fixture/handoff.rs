use super::*;

pub(super) fn episodic_handoff_and_diff_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join("AGENTS.md"), "# Rules\nKeep lines short.\n")?;
    fs::write(
        dir.path().join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\n\
            test('a', () => expect(clampToMaximum(5, 5)).toBe(5))\n\
            test('b', () => expect(clampToMaximum(2, 2)).toBe(2))\n",
    )?;
    repo.git(&["add", "AGENTS.md", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "docs"])?;
    let mut team = Team {
        model: HandoffModel {
            phase: 0,
            saw_docs: false,
            saw_source_size: false,
            saw_covered_note: false,
            saw_judge_reasons: false,
            saw_change_diff: false,
            case,
        },
        sandbox: Disposable::new(case)?,
    };
    let r0 = run_once(&repo, 0, &mut team)?;
    assert!(
        r0.outcome == Outcome::NoFinding,
        "phase 0 expected NoFinding"
    );

    touch_range(&repo, case)?;
    let r1 = run_once(&repo, 1, &mut team)?;
    assert!(
        r1.outcome == Outcome::Duplicate,
        "2x duplicate judge must produce Outcome::Duplicate, got {:?}",
        r1.outcome
    );

    check_duplicate(&repo)?;
    let r2 = run_once(&repo, 2, &mut team)?;
    let st2 = repo.state()?;
    assert!(r2.outcome == Outcome::Ready);
    assert!(st2.changes.is_empty());
    assert!(st2.changes_break.is_empty());
    assert!(team.model.saw_docs);
    assert!(team.model.saw_source_size);
    assert!(team.model.saw_covered_note);
    assert!(team.model.saw_judge_reasons);
    assert!(
        team.model.saw_change_diff,
        "run={:?} changes={:?}/{:?} docs={} size={} covered={} reasons={} diff={}",
        r2.outcome,
        st2.changes,
        st2.changes_break,
        team.model.saw_docs,
        team.model.saw_source_size,
        team.model.saw_covered_note,
        team.model.saw_judge_reasons,
        team.model.saw_change_diff
    );
    Ok(())
}

fn run_once(
    repo: &Repo,
    phase: usize,
    team: &mut Team<HandoffModel, Disposable>,
) -> Result<symbiote_engine::Record> {
    team.model.phase = phase;
    Controller {
        repo,
        options: Options {
            rounds_per_day: 20,
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(team)?
    .context("missing round")
}

fn touch_range(repo: &Repo, case: Sample) -> Result<()> {
    fs::write(
        repo.root.join("range.ts"),
        format!("{}\nexport const extra = 1\n", case.source),
    )?;
    fs::write(
        repo.root.join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\n\
            test('a', () => expect(clampToMaximum(5, 5)).toBe(5))\n",
    )?;
    repo.git(&["add", "range.ts", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "ext-edit"])?;

    Ok(())
}

fn check_duplicate(repo: &Repo) -> Result<()> {
    let st1 = repo.state()?;
    assert!(
        st1.changes.len() + st1.changes_break.len() == 1,
        "external change must retain the second lens after first hunt: {:?} / {:?}",
        st1.changes,
        st1.changes_break
    );
    let report = repo.report(16)?;
    assert!(
        report["attention"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "spec_or_test_removed"))
    );
    assert!(
        report["removed_checks"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "range.test.ts")),
        "spec_or_test_removed alert missed: {report}"
    );
    let plan_after_dup = repo.plan(repo.discover(Some(Runtime::Bun))?, Runtime::Bun, "", 0)?;
    assert!(
        plan_after_dup.advice.refuted_claims.is_empty(),
        "duplicate outcome polluted refuted_claims: {:?}",
        plan_after_dup.advice.refuted_claims
    );

    Ok(())
}

struct HandoffModel {
    phase: usize,
    saw_docs: bool,
    saw_source_size: bool,
    saw_covered_note: bool,
    saw_judge_reasons: bool,
    saw_change_diff: bool,
    case: Sample,
}

impl Model for HandoffModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let inst = payload["instructions"].as_str().unwrap_or("");

            self.observe_context(&payload);
            if self.phase == 0 {
                return Ok(response(
                    json!({"finding":null,"covered":"checked clamp negative paths"}),
                ));
            }
            if self.phase == 1 {
                if inst.contains("SKEPTICAL REFUTATION") {
                    return Ok(response(
                        json!({"approve":false,"reason":"duplicate","summary":"already tracked"}),
                    ));
                }
                return Ok(response(
                    json!({"finding":{"title":"dup bug","probe":self.case.probe}}),
                ));
            }
            if payload["guidance"]["covered_notes"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "checked clamp negative paths"))
            {
                self.saw_covered_note = true;
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return Ok(response(json!({
                    "approve": true,
                    "reason": "supported",
                    "summary": "range.ts line 1 uses Math.max instead of Math.min"
                })));
            }
            if inst.contains("Fix ONLY the single proven") {
                if payload["judge_reasons"].as_array().is_some_and(|a| {
                    a.iter().any(|v| {
                        v.as_str()
                            .is_some_and(|s| s.contains("Math.max instead of Math.min"))
                    })
                }) {
                    self.saw_judge_reasons = true;
                }
                return Ok(response(
                    json!({"before":self.case.before,"after":self.case.after}),
                ));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                return Ok(response(
                    json!({"approve":true,"reason":"supported","summary":"ok"}),
                ));
            }
            Ok(response(
                json!({"finding":{"title":"upper bound","probe":self.case.probe}}),
            ))
        })
    }
}

impl HandoffModel {
    fn observe_context(&mut self, payload: &Value) {
        if payload["catalog"]
            .as_array()
            .is_some_and(|c| c.iter().any(|e| e[1] == "AGENTS.md"))
        {
            self.saw_docs = true;
        }
        if payload["source_size"].as_u64().is_some_and(|n| n > 0)
            && payload["source_next_byte"].as_u64().is_some_and(|n| n > 0)
        {
            self.saw_source_size = true;
        }
        if payload["change_diff"]
            .as_str()
            .is_some_and(|d| d.contains("Math.max"))
        {
            self.saw_change_diff = true;
        }
    }
}
