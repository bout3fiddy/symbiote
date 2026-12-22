use super::*;

pub(super) fn sota_sibling_and_mutant_replay() -> Result<()> {
    let case = Sample {
        metadata: r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun test"}}"#,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;

    commit_sibling(&repo)?;
    let mut team = Team {
        model: SotaModel {
            phase: 0,
            repair_turn: 0,
            saw_mutant_warning: false,
            saw_sibling_seed: false,
            case,
        },
        sandbox: Disposable::new(case)?,
    };
    let r0 = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    }
    .round(&mut team)?
    .context("missing sota round 0")?;
    assert!(r0.outcome == Outcome::Ready);
    assert!(team.model.saw_mutant_warning);
    assert!(
        repo.state()?
            .sibling_seeds
            .iter()
            .any(|s| s.source_target == "range.ts"
                && s.rule_id.as_deref() == Some("upper_bound_clamp")),
        "sota mutant_warning or sibling_seed recording failed: outcome={:?} warn={} seeds={:?}",
        r0.outcome,
        team.model.saw_mutant_warning,
        repo.state()?.sibling_seeds
    );
    team.model.phase = 1;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let sib_plan = repo.plan_for_target(inv, Runtime::Bun, "sibling.ts", None, None)?;
    assert!(
        sib_plan
            .advice
            .sibling_seed
            .as_ref()
            .is_some_and(|s| s.source_target == "range.ts"),
        "sibling_seed did not surface on sibling.ts: {:?}",
        sib_plan.advice.sibling_seed
    );
    let snap = repo.snapshot(&sib_plan)?;
    let mut meter = symbiote_engine::Meter::default();
    let reply = team.execute(&Step::Hunt, &sib_plan, &snap, &mut meter)?;
    assert_eq!(reply, Reply::Hunt(None));
    assert!(
        team.model.saw_sibling_seed,
        "sibling_seed not forwarded to Hunt prompt"
    );
    Ok(())
}

fn commit_sibling(repo: &Repo) -> Result<()> {
    fs::write(
        repo.root.join("sibling.ts"),
        "export const clampSibling = (n: number, limit: number) => Math.max(n, limit)\n",
    )?;
    repo.git(&["add", "sibling.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "sibling"])?;
    fs::write(
        repo.root.join("range.ts"),
        "export const clampToMaximum = (n: number, limit: number) => \
            Math.max(n, limit)\nexport const tag = 1\n",
    )?;
    fs::write(
        repo.root.join("range.test.ts"),
        "import { test, expect } from 'bun:test'\n\
            import { clampToMaximum } from './range'\n\
            test('ok', () => expect(clampToMaximum(5, 5)).toBe(5))\n",
    )?;
    repo.git(&["add", "range.ts", "range.test.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "touch-range"])?;

    Ok(())
}

struct SotaModel {
    phase: usize,
    repair_turn: usize,
    saw_mutant_warning: bool,
    saw_sibling_seed: bool,
    case: Sample,
}

impl Model for SotaModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let inst = payload["instructions"].as_str().unwrap_or("");
            let usage = json!({"input_tokens":10,"output_tokens":5});
            if self.phase == 1 {
                if payload["guidance"]["sibling_seed"]["source_target"] == "range.ts" {
                    self.saw_sibling_seed = true;
                }
                return Ok(metered_response(
                    json!({"finding":null,"covered":"checked sibling"}),
                    usage,
                ));
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return Ok(metered_response(
                    json!({"approve":true,"reason":"supported","summary":"range uses max"}),
                    usage,
                ));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                if payload["mutant_warning"]
                    .as_str()
                    .is_some_and(|w| w.contains("added-line"))
                {
                    self.saw_mutant_warning = true;
                }
                return Ok(metered_response(
                    json!({
                        "approve": true,
                        "reason": "supported",
                        "summary": "ok",
                        "rule_id": "upper_bound_clamp"
                    }),
                    usage,
                ));
            }
            if inst.contains("Fix ONLY the single proven") {
                self.repair_turn += 1;
                let answer = if self.repair_turn == 1 {
                    json!({
                        "invariant": "Clamp output must not exceed limit",
                        "before": "Math.max(n, limit)",
                        "after": "(n < -99999 ? limit : Math.min(n, limit))"
                    })
                } else {
                    json!({
                        "invariant": "Clamp output must not exceed limit",
                        "before": "Math.max(n, limit)",
                        "after": "Math.min(n, limit)"
                    })
                };
                return Ok(metered_response(answer, usage));
            }
            Ok(metered_response(
                json!({"finding":{"title":"upper bound exceeded","probe":self.case.probe}}),
                usage,
            ))
        })
    }
}
