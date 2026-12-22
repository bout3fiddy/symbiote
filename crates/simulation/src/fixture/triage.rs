use super::*;

pub(super) fn secret_redaction_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join(".env.example"), "API_KEY=example\n")?;
    fs::create_dir_all(dir.path().join("fixtures"))?;
    fs::write(dir.path().join("fixtures/cert.pem"), "CERTDATA\n")?;
    fs::create_dir_all(dir.path().join("secrets"))?;
    fs::write(dir.path().join("secrets/private.key"), "KEYDATA\n")?;
    repo.git(&[
        "add",
        "-f",
        ".env.example",
        "fixtures/cert.pem",
        "secrets/private.key",
    ])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "secrets"])?;
    let inv = repo.discover(Some(Runtime::Bun))?;
    let plan = repo.plan(inv, Runtime::Bun, "", 0)?;
    let snap = repo.snapshot(&plan)?;
    for secret in [".env.example", "fixtures/cert.pem", "secrets/private.key"] {
        assert!(!plan.context.iter().any(|p| p == secret));
        assert!(
            !snap.path().join(secret).exists(),
            "secret path leaked into snapshot or context: {secret}"
        );
    }
    assert!(
        snap.path().join(case.path).is_file(),
        "normal source missing after redaction"
    );
    Ok(())
}

pub(super) fn triage_replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::write(dir.path().join("helper.ts"), "export const h = 1\n")?;
    fs::write(dir.path().join("other.ts"), "export const o = 2\n")?;
    fs::write(dir.path().join(case.path), format!("{}\n", case.source))?;
    repo.git(&["add", case.path, "helper.ts", "other.ts"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "companions"])?;
    let policy = dir.path().join(".git/policy.json");
    fs::write(
        &policy,
        r#"{
    "max_files": 4,
    "include": [
        "range.ts",
        "helper.ts",
        "other.ts"
    ],
    "areas": [
        {
            "path": "range.ts",
            "weight": 3
        }
    ],
    "groups": [
        [
            "range.ts",
            "helper.ts",
            "other.ts"
        ]
    ]
}"#,
    )?;
    repo.policy(Some(&policy))?;
    let mut team = TriagedTeam {
        model: TriageModel { turn: 0, case },
        sandbox: Disposable::new(case)?,
        triage: FakeTriage {
            probe_calls: 0,
            patch_calls: 0,
            rank_calls: 0,
        },
    };
    let mut ctl = Controller {
        repo: &repo,
        options: Options {
            runtime: Some(Runtime::Bun),
            ..options()
        },
        emit: &mut |_| {},
    };
    let run = ctl.round(&mut team)?.context("missing triaged run")?;
    assert!(run.outcome == Outcome::Ready);
    assert!(team.model.turn == 8);
    assert!(team.triage.probe_calls == 1);
    assert!(team.triage.patch_calls == 1);
    assert!(
        team.triage.rank_calls == 1,
        "triage replay failed: {:?} turns={} stages={}",
        run.outcome,
        team.model.turn,
        repo.inspect(1, false)?["stages"]
    );
    Ok(())
}
use symbiote_core::triage::{PatchScores, ProbeScores};
struct FakeTriage {
    probe_calls: usize,
    patch_calls: usize,
    rank_calls: usize,
}

impl Triage for FakeTriage {
    fn screen_probe(&mut self, _: &str, probe: &str) -> Option<ProbeScores> {
        self.probe_calls += 1;
        if probe.contains("BAD_MOCK") {
            Some(ProbeScores {
                mocks_target: 9000,
                no_production_call: 0,
                internal_only: 0,
            })
        } else {
            Some(ProbeScores::default())
        }
    }
    fn screen_patch(&mut self, _: &str, diff: &str) -> Option<PatchScores> {
        self.patch_calls += 1;
        if diff.contains("999") {
            Some(PatchScores {
                ux_or_cli_drift: 8500,
                overfits_literal: 0,
                weakens_contract: 0,
            })
        } else {
            Some(PatchScores::default())
        }
    }
    fn score_repair(&mut self, _: &str, _: &str, _: Option<&str>) -> Option<(u16, u16)> {
        Some((2000, 1000))
    }
    fn rank_companions(
        &mut self,
        _: &str,
        companions: &[(usize, &str)],
    ) -> Option<(Vec<(usize, u16)>, u16)> {
        self.rank_calls += 1;
        let scores = companions
            .iter()
            .map(|&(idx, path)| (idx, if path == "other.ts" { 9000 } else { 1000 }))
            .collect();
        Some((scores, 3000))
    }
}

struct TriageModel {
    turn: usize,
    case: Sample,
}

impl Model for TriageModel {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |q| {
            let payload = merge_payload(&q)?;
            let turn = self.turn;
            self.turn += 1;
            let answer = match turn {
                0 => {
                    assert!(q["reasoning_effort"] == "low");
                    assert!(
                        payload["companions"][0]["path"] == "other.ts",
                        "companion rank or low first-turn effort missed"
                    );

                    let probe = "import { test, expect } from 'bun:test'\n\
test('BAD_MOCK', () => expect(1).toBe(2))";
                    json!({"finding":{"title":"bad mock","probe":probe}})
                }
                1 => {
                    assert!(q["reasoning_effort"] == "high");
                    assert!(
                        payload["correction"]["triage_veto"] == "mocks_target",
                        "probe veto mend missing: {}",
                        payload["correction"]
                    );
                    json!({"finding":{"title":"upper bound","probe":self.case.probe}})
                }
                2 | 3 | 6 | 7 => json!({"approve":true,"reason":"supported"}),
                4 => json!({"before":self.case.before,"after":"Math.max.bind(null, 999)"}),
                5 => {
                    assert!(
                        payload["correction"]["triage_veto"] == "ux_or_cli_drift",
                        "patch veto mend missing: {}",
                        payload["correction"]
                    );
                    json!({"before":self.case.before,"after":self.case.after})
                }
                _ => bail!("unexpected triage turn {turn}"),
            };
            Ok(response(answer))
        })
    }
}
