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
    set_aside(&repo)?;
    let mut team = Team {
        model: HandoffModel {
            phase: 0,
            saw_docs: false,
            saw_source_size: false,
            saw_covered_note: false,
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

    let Some(symbiote_engine::Search::Files { rule, .. }) = r0.ticket.search else {
        bail!("no files");
    };
    repo.mark(&[rule], Some(symbiote_core::Severity::Critical), None, None)?;
    touch_range(&repo, case)?;
    let r1 = run_once(&repo, 1, &mut team)?;
    assert!(r1.outcome == Outcome::Ready);
    assert!(team.model.saw_docs);
    assert!(team.model.saw_source_size);
    assert!(team.model.saw_covered_note);
    assert!(
        team.model.saw_change_diff,
        "run={:?} docs={} size={} covered={} diff={}",
        r1.outcome,
        team.model.saw_docs,
        team.model.saw_source_size,
        team.model.saw_covered_note,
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
            hunts_per_day: 20,
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    }
    .continue_round(team, (0, Held::new()), |_, _, held| pair::join(repo, held))?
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
    fs::write(repo.root.join("AGENTS.md"), "# Rules\nKeep it short.\n")?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qam", "newer"])?;
    set_aside(repo)
}

struct HandoffModel {
    phase: usize,
    saw_docs: bool,
    saw_source_size: bool,
    saw_covered_note: bool,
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
                return Ok(response(json!({"finding":null,"covered":model::NOTE})));
            }
            if payload["guidance"]["covered_notes"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == model::NOTE))
            {
                self.saw_covered_note = true;
            }
            if inst.contains("SKEPTICAL REFUTATION") {
                return Ok(response(json!({"approve": true, "reason": "supported"})));
            }
            if inst.contains("Fix the single proven bug at its root cause")
                || payload["evidence"]["bugs"].is_array()
            {
                return Ok(response(pair::answer(&payload, self.case.fix())));
            }
            if inst.contains("Audit the RAW PROPOSED") {
                let vote = json!({"approve":true,"reason":"supported","summary":"ok"});
                return Ok(response(pair::answer(&payload, vote)));
            }
            Ok(response(
                json!({"finding":{"title":"upper bound","probe":self.case.probe}}),
            ))
        })
    }
}

impl HandoffModel {
    fn observe_context(&mut self, payload: &Value) {
        if payload["repo_docs"].to_string().contains("AGENTS.md") {
            self.saw_docs = true;
        }
        if payload["source_size"].as_u64().is_some_and(|n| n > 0) {
            self.saw_source_size = true;
        }
        let has_change = payload["change_diff"]
            .as_str()
            .is_some_and(|d| d.starts_with("ext-edit\n") && d.contains("+export const extra = 1"));
        assert!(!has_change || payload["guidance"]["signal"].is_object());
        self.saw_change_diff |= has_change;
    }
}
