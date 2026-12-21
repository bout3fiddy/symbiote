use crate::Repo;
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Action, Feedback, Outcome};

type Counts = BTreeMap<String, u64>;

fn add(map: &mut Counts, key: &str) {
    *map.entry(key.to_string()).or_default() += 1;
}

#[derive(Default, Serialize)]
struct StageReport {
    attempts: u64,
    measured: u64,
    duration_ms: u64,
    outcomes: Counts,
    reasons: Counts,
}

#[derive(Default, Serialize)]
struct Usage {
    calls: u64,
    metered_calls: u64,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    estimated_calls: u64,
    estimated_usd: Option<f64>,
    priced_calls: u64,
    known_usd: Option<f64>,
}

#[derive(Default, Serialize)]
struct FileReport {
    rounds: u64,
    proven: u64,
    proposed: u64,
    landed: u64,
    reported_regressions: u64,
    last_run: u64,
    outcomes: Counts,
}

fn name(item: impl Serialize) -> String {
    json!(item).as_str().unwrap_or("pending").to_string()
}

impl Repo {
    pub fn report(&self, last: u64) -> Result<Value> {
        let runs = self.traces(last)?;
        let mut outcomes = Counts::new();
        let mut stages = BTreeMap::<String, StageReport>::new();
        let mut models = BTreeMap::<String, Usage>::new();
        let mut files = BTreeMap::<String, FileReport>::new();
        let mut repeats = vec![];
        let mut feedback = Counts::new();
        let mut landed = BTreeMap::new();
        let mut guards = Counts::new();
        let mut distinct = BTreeSet::new();
        let mut elapsed = vec![];
        let mut ready = vec![];
        let mut pending = vec![];
        let mut checks = Counts::new();
        let mut proven = 0;
        let mut sandbox_calls = 0;
        let mut sandbox_ms = 0;
        let mut cached = 0;
        let mut proposals = 0;
        let mut confirmed = 0;
        let mut failures = 0;
        for t in runs.iter().rev() {
            let id = t.run.id;
            let file = files.entry(t.run.target.clone()).or_default();
            file.last_run = id;
            file.rounds += 1;
            let outcome = name(t.outcome);
            add(&mut outcomes, &outcome);
            add(&mut file.outcomes, &outcome);
            if t.cached {
                cached += 1;
            }
            if let Some(end) = t.finished_ms {
                elapsed.push(end.saturating_sub(t.started_ms));
            } else {
                pending.push(id);
            }
            if t.outcome == Some(Outcome::Ready) {
                ready.push(id);
            }
            if t.run.proposal.is_some() {
                proposals += 1;
                file.proposed += 1;
            }
            if let Some(value) = t.feedback {
                add(&mut feedback, &name(value));
                file.reported_regressions += u64::from(value == Feedback::Regressed);
            }
            if t.outcome == Some(Outcome::Landed) {
                file.landed += 1;
            }
            for step in &t.stages {
                let part = stages.entry(name(step.action)).or_default();
                part.attempts += 1;
                add(&mut part.outcomes, &step.result);
                if let Some(ms) = step.duration_ms {
                    part.measured += 1;
                    part.duration_ms += ms;
                }
                if step.result == "error" {
                    failures += 1;
                }
                if step.action == Action::Prove && step.result == "reproduced" {
                    proven += 1;
                    file.proven += 1;
                    if let Some(key) = &t.fingerprint {
                        distinct.insert(key);
                        let identity = (&t.run.base.branch, key);
                        if let Some(previous) = landed.get(&identity) {
                            repeats.push(
                                json!({"previous":previous,"repeated":id,"target":t.run.target}),
                            );
                        }
                        if t.outcome == Some(Outcome::Landed) {
                            landed.insert(identity, id);
                        }
                    }
                }
                if step.action == Action::Judge && step.result == "approved" {
                    confirmed += 1;
                }
                if matches!(
                    step.action,
                    Action::Baseline | Action::Prove | Action::Verify
                ) {
                    sandbox_calls += 1;
                    sandbox_ms += step.duration_ms.unwrap_or_default();
                }
                let m = &step.meter;
                for status in m.guards.values() {
                    add(&mut guards, status);
                }
                if let Some(r) = &m.reason {
                    add(&mut part.reasons, r);
                }
                for c in &m.checks {
                    if matches!(c.phase.as_str(), "setup" | "check") && c.code != 0 {
                        add(
                            &mut checks,
                            &format!("{}[{}] exit {}", c.phase, c.index, c.code),
                        );
                    }
                }
                if let Some(model) = &m.model {
                    let cost = models.entry(model.clone()).or_default();
                    cost.calls += 1;
                    if let (Some(input), Some(output)) = (m.input_tokens, m.output_tokens) {
                        cost.metered_calls += 1;
                        cost.input_tokens += u64::from(input);
                        cost.cached_tokens += u64::from(m.cached_tokens.unwrap_or_default());
                        cost.output_tokens += u64::from(output);
                    }
                    if let Some(nano) = m.estimated_nano_usd {
                        cost.estimated_calls += 1;
                        *cost.estimated_usd.get_or_insert(0.0) += nano as f64 / 1e9;
                    }
                    if let Some(usd) = m.reported_usd {
                        cost.priced_calls += 1;
                        *cost.known_usd.get_or_insert(0.0) += usd;
                    }
                }
            }
        }
        elapsed.sort_unstable();
        let percentile = |p: usize| {
            elapsed
                .get((p * elapsed.len()).div_ceil(100).saturating_sub(1))
                .copied()
        };
        let state = self.state()?;
        Ok(json!({
            "imported":self.seed_overview()?, "window":{"requested":last,"traced":runs.len(),"untraced":state.sequence.min(last).saturating_sub(runs.len() as u64),
                "first_ms":runs.last().map(|t|t.started_ms),"latest_ms":runs.first().map(|t|t.started_ms)},
            "active":state.active,"pending":pending,"ready":ready,"outcomes":outcomes,"feedback":feedback,
            "reproduced":proven,"distinct_probes_reproduced":distinct.len(),"judge_approved":confirmed,"proposals":proposals,
            "guard_replays":guards,"same_probe_after_land":repeats,"round_duration_ms":{"p50":percentile(50),"p95":percentile(95)},
            "baseline_cache_hits":cached,"worker_errors":failures,"sandbox_dispatches":sandbox_calls,"sandbox_wall_ms":sandbox_ms,
            "check_failures":checks,"stages":stages,"models":models,"targets":files
        }))
    }
}

impl Repo {
    pub fn inbox(&self, last: u64) -> Result<Value> {
        let current = self.base()?;
        let mut items = vec![];
        let mut grouped = BTreeSet::new();
        for t in self.traces(last)? {
            if let Some(key) = &t.fingerprint
                && !grouped.insert((t.run.base.branch.clone(), key.clone()))
            {
                continue;
            }
            if t.feedback == Some(Feedback::FalsePositive) {
                continue;
            }
            let reason = match t.outcome {
                Some(Outcome::Ready) if t.run.base != current => "base_changed",
                Some(Outcome::Ready) => "proposal",
                Some(Outcome::Regression | Outcome::Rejected | Outcome::NoRepair) => "unresolved",
                Some(Outcome::BaselineFailed) => "baseline_failed",
                Some(Outcome::Interrupted) | None => "inspect",
                Some(Outcome::Landed) if t.feedback == Some(Feedback::Regressed) => "regressed",
                Some(Outcome::Landed)
                    if t.delivery
                        .as_ref()
                        .is_some_and(|d| d.gate == symbiote_core::accept::Gate::Failed) =>
                {
                    "post_merge_failed"
                }
                _ => continue,
            };
            items.push(
                json!({"id":t.run.id,"base":t.run.base,"target":t.run.target,"title":t.title,
                "changed":t.changed,"reason":reason,"outcome":t.outcome,"proposal":t.run.proposal,"delivery":t.delivery}),
            );
        }
        Ok(json!({"current":current,"window":last,"active":self.state()?.active,"items":items}))
    }
}
