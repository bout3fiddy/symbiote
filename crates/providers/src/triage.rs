use serde_json::{Value, json};
use std::time::Duration;
use symbiote_core::triage::{BPS_MAX, PatchScores, ProbeScores};

const SYSTEMONE_URL: &str = "https://api.inference.boundless.network/v1/systemone";
const LAYA_MODEL: &str = "convaiinnovations/laya";
const STATE_CHARS_MAX: usize = 7_500;
const CRITERION_CHARS_MAX: usize = 48;
const TIMEOUT_SECS: u64 = 3;
const REPLY_BYTES_MAX: u64 = 16 * 1024;
const COMPANIONS_MAX: usize = 8;
const QUESTIONS_MAX: usize = COMPANIONS_MAX + 1;
pub(crate) const KEY_BYTES_MAX: usize = 4096;
const _: () = {
    assert!(QUESTIONS_MAX >= 3);
    assert!(QUESTIONS_MAX * CRITERION_CHARS_MAX < STATE_CHARS_MAX);
    assert!(STATE_CHARS_MAX < usize::MAX / 4);
    assert!(REPLY_BYTES_MAX >= QUESTIONS_MAX as u64 * 32);
    assert!(BPS_MAX == 100 * 100);
};

pub trait Triage {
    fn screen_probe(&mut self, _target: &str, _probe: &str) -> Option<ProbeScores> {
        None
    }
    fn screen_patch(&mut self, _target: &str, _diff: &str) -> Option<PatchScores> {
        None
    }
    fn score_repair(
        &mut self,
        _target: &str,
        _title: &str,
        _diff: Option<&str>,
    ) -> Option<(u16, u16)> {
        None
    }
    fn rank_companions(
        &mut self,
        _target: &str,
        _companions: &[(usize, &str)],
    ) -> Option<(Vec<(usize, u16)>, u16)> {
        None
    }
}

#[derive(Default)]
pub struct NoTriage;

impl Triage for NoTriage {}

pub struct Laya {
    agent: ureq::Agent,
    key: String,
    available: bool,
}

fn to_bps(prob: f64) -> Option<u16> {
    if !(0.0..=1.0).contains(&prob) {
        return None;
    }
    let scaled = prob * f64::from(BPS_MAX);
    let bps = scaled.round() as u16;
    assert!(bps <= BPS_MAX);
    assert!((f64::from(bps) - scaled).abs() <= 0.5);
    Some(bps)
}

fn state(parts: &[&str]) -> String {
    assert!(!parts.is_empty());
    let text: String = parts
        .iter()
        .flat_map(|part| part.chars())
        .take(STATE_CHARS_MAX)
        .collect();
    assert!(text.len() <= STATE_CHARS_MAX * 4);
    assert!(text.starts_with("target:"));
    text
}

impl Laya {
    pub fn from_env() -> Option<Self> {
        let key = std::env::var("BOUNDLESS_API_KEY").ok()?;
        if key.len() > KEY_BYTES_MAX || key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic())
        {
            return None;
        }
        assert!(SYSTEMONE_URL.starts_with("https://api.inference.boundless.network/"));
        assert!(!SYSTEMONE_URL.contains('?'));
        let cfg = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(TIMEOUT_SECS)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Some(Self {
            agent: ureq::Agent::new_with_config(cfg),
            key,
            available: true,
        })
    }

    pub fn available(&self) -> bool {
        self.available
    }

    fn ask_batch(&mut self, state: &str, criteria: &[&str]) -> Option<Vec<u16>> {
        if !self.available || criteria.is_empty() {
            return None;
        }
        assert!(criteria.len() <= QUESTIONS_MAX);
        assert!(state.chars().count() <= STATE_CHARS_MAX);
        assert!(criteria.iter().all(|criterion| !criterion.is_empty()));
        assert!(
            criteria
                .iter()
                .all(|criterion| criterion.len() <= CRITERION_CHARS_MAX)
        );
        let body = json!({
            "model": LAYA_MODEL,
            "state": state,
            "questions": criteria,
        });
        assert_eq!(body.as_object()?.len(), 3);
        assert_eq!(body["questions"].as_array()?.len(), criteria.len());
        let mut response = self
            .agent
            .post(SYSTEMONE_URL)
            .header("Authorization", format!("Bearer {}", self.key))
            .send_json(&body)
            .ok()?;
        let code = response.status().as_u16();
        if matches!(code, 402 | 403) {
            self.available = false;
            return None;
        }
        if !response.status().is_success() {
            return None;
        }
        let reply: Value = response
            .body_mut()
            .with_config()
            .limit(REPLY_BYTES_MAX)
            .read_json()
            .ok()?;
        let list = reply["probabilities"]
            .as_array()
            .or_else(|| reply["scores"].as_array())?;
        if list.len() != criteria.len() {
            return None;
        }
        let scores: Vec<_> = list
            .iter()
            .map(|v| v.as_f64().and_then(to_bps))
            .collect::<Option<_>>()?;
        assert_eq!(scores.len(), criteria.len());
        assert!(scores.iter().all(|&score| score <= BPS_MAX));
        Some(scores)
    }
}

impl Triage for Laya {
    fn screen_probe(&mut self, target: &str, probe: &str) -> Option<ProbeScores> {
        let state = state(&["target:", target, "\nprobe:\n", probe]);
        let scores = self.ask_batch(
            &state,
            &[
                "mocks the target module itself",
                "never calls production code",
                "tests private internal detail only",
            ],
        )?;
        assert_eq!(scores.len(), 3);
        Some(ProbeScores {
            mocks_target: scores[0],
            no_production_call: scores[1],
            internal_only: scores[2],
        })
    }

    fn screen_patch(&mut self, target: &str, diff: &str) -> Option<PatchScores> {
        let state = state(&["target:", target, "\ndiff:\n", diff]);
        let scores = self.ask_batch(
            &state,
            &[
                "changes user-facing UX or CLI output",
                "overfits literal test input values",
                "weakens existing contract or guard",
            ],
        )?;
        assert_eq!(scores.len(), 3);
        Some(PatchScores {
            ux_or_cli_drift: scores[0],
            overfits_literal: scores[1],
            weakens_contract: scores[2],
        })
    }

    fn score_repair(
        &mut self,
        target: &str,
        title: &str,
        diff: Option<&str>,
    ) -> Option<(u16, u16)> {
        let state = match diff {
            Some(d) => state(&["target:", target, "\ntitle:", title, "\ndiff:\n", d]),
            None => state(&["target:", target, "\ntitle:", title]),
        };
        let scores = self.ask_batch(
            &state,
            &[
                "needs multi-file or complex repair",
                "patch looks shallow or incomplete",
            ],
        )?;
        assert_eq!(scores.len(), 2);
        Some((scores[0], scores[1]))
    }

    fn rank_companions(
        &mut self,
        target: &str,
        companions: &[(usize, &str)],
    ) -> Option<(Vec<(usize, u16)>, u16)> {
        if companions.is_empty() {
            return None;
        }
        let limited = &companions[..companions.len().min(COMPANIONS_MAX)];
        assert!(!limited.is_empty());
        assert!(limited.len() < QUESTIONS_MAX);
        let list = limited
            .iter()
            .map(|(s, p)| format!("{s}:{p:.STATE_CHARS_MAX$}"))
            .collect::<Vec<_>>()
            .join("\n");
        let state = state(&["target:", target, "\ncompanions:\n", &list]);
        let mut qs: Vec<String> = limited
            .iter()
            .map(|(s, _)| {
                format!("slot {s} relevant to target bugs")
                    .chars()
                    .take(CRITERION_CHARS_MAX)
                    .collect()
            })
            .collect();
        qs.push("requires deep multi-step reasoning".into());
        let refs: Vec<&str> = qs.iter().map(String::as_str).collect();
        let scores = self.ask_batch(&state, &refs)?;
        assert_eq!(scores.len(), limited.len() + 1);
        let (&synthesis, relevance) = scores.split_last()?;
        let pairs: Vec<_> = limited
            .iter()
            .zip(relevance)
            .map(|((slot, _), &score)| (*slot, score))
            .collect();
        assert_eq!(pairs.len(), limited.len());
        assert!(
            pairs
                .iter()
                .zip(limited)
                .all(|(pair, entry)| pair.0 == entry.0)
        );
        Some((pairs, synthesis))
    }
}
