use serde_json::{Value, json};
use std::time::Duration;
use symbiote_core::triage::{BPS_MAX, PatchScores, ProbeScores};

const SYSTEMONE_URL: &str = "https://api.inference.boundless.network/v1/systemone";
const LAYA_MODEL: &str = "convaiinnovations/laya";
const STATE_CHARS_MAX: usize = 7_500;
const CRITERION_CHARS_MAX: usize = 48;
const TIMEOUT_SECS: u64 = 3;
const REPLY_BYTES_MAX: u64 = 16 * 1024;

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
    Some(((prob * f64::from(BPS_MAX)).round() as u16).min(BPS_MAX))
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

impl Laya {
    pub fn from_env() -> Option<Self> {
        let key = std::env::var("BOUNDLESS_API_KEY").ok()?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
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
        let bounded_state = truncate_chars(state, STATE_CHARS_MAX);
        let qs: Vec<String> = criteria
            .iter()
            .map(|c| truncate_chars(c, CRITERION_CHARS_MAX))
            .collect();
        let body = json!({
            "model": LAYA_MODEL,
            "state": bounded_state,
            "questions": qs,
        });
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
        list.iter().map(|v| v.as_f64().and_then(to_bps)).collect()
    }
}

impl Triage for Laya {
    fn screen_probe(&mut self, target: &str, probe: &str) -> Option<ProbeScores> {
        let state = format!("target:{target}\nprobe:\n{probe}");
        let scores = self.ask_batch(
            &state,
            &[
                "mocks the target module itself",
                "never calls production code",
                "tests private internal detail only",
            ],
        )?;
        Some(ProbeScores {
            mocks_target: scores[0],
            no_production_call: scores[1],
            internal_only: scores[2],
        })
    }

    fn screen_patch(&mut self, target: &str, diff: &str) -> Option<PatchScores> {
        let state = format!("target:{target}\ndiff:\n{diff}");
        let scores = self.ask_batch(
            &state,
            &[
                "changes user-facing UX or CLI output",
                "overfits literal test input values",
                "weakens existing contract or guard",
            ],
        )?;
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
            Some(d) => format!("target:{target}\ntitle:{title}\ndiff:\n{d}"),
            None => format!("target:{target}\ntitle:{title}"),
        };
        let scores = self.ask_batch(
            &state,
            &[
                "needs multi-file or complex repair",
                "patch looks shallow or incomplete",
            ],
        )?;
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
        let limited: Vec<(usize, &str)> = companions.iter().copied().take(8).collect();
        let list = limited
            .iter()
            .map(|(s, p)| format!("{s}:{p}"))
            .collect::<Vec<_>>()
            .join("\n");
        let state = format!("target:{target}\ncompanions:\n{list}");
        let mut qs: Vec<String> = limited
            .iter()
            .map(|(s, _)| format!("slot {s} relevant to target bugs"))
            .collect();
        qs.push("requires deep multi-step reasoning".into());
        let refs: Vec<&str> = qs.iter().map(String::as_str).collect();
        let scores = self.ask_batch(&state, &refs)?;
        let synthesis = *scores.last()?;
        let pairs = limited
            .iter()
            .zip(scores.iter())
            .map(|((slot, _), &score)| (*slot, score))
            .collect();
        Some((pairs, synthesis))
    }
}
