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
    models: BTreeMap<String, Counts>,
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
    fn recurrence(&self, runs: &[crate::Trace], partial: bool) -> Result<Value> {
        const WINDOW: usize = 50;
        const ALERT: usize = 5;
        let mut landed = runs
            .iter()
            .filter(|t| t.outcome == Some(Outcome::Landed))
            .collect::<Vec<_>>();
        landed.sort_by_key(|t| std::cmp::Reverse(t.finished_ms));
        let mut rows = landed
            .into_iter()
            .take(WINDOW)
            .map(|t| {
                (
                    format!("run-{}", t.run.id),
                    t.rule_id().cloned().unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>();
        let incomplete = partial && rows.len() < WINDOW;
        let file = self.state_dir.join("rules.json");
        if !incomplete && rows.len() < WINDOW && file.try_exists()? {
            let older: Vec<(u64, String)> =
                serde_json::from_slice(&crate::learning::bounded(&file, 16 * 1024)?)?;
            anyhow::ensure!(
                older.len() <= WINDOW
                    && older.iter().all(|(_, rule)| rule.len() <= 64
                        && rule
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')),
                "invalid historical rule IDs"
            );
            rows.extend(
                older
                    .into_iter()
                    .rev()
                    .take(WINDOW - rows.len())
                    .map(|(id, name)| (format!("import-{id}"), name)),
            );
        }
        let mut rules = BTreeMap::<String, Vec<String>>::new();
        for (run, rule) in &rows {
            if !matches!(rule.as_str(), "" | "one_off" | "unclassified") {
                rules.entry(rule.clone()).or_default().push(run.clone());
            }
        }
        let repeats = rules.values().map(|ids| ids.len() - 1).sum::<usize>();
        let due = rules
            .iter()
            .filter(|(_, ids)| ids.len() >= ALERT)
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        Ok(
            json!({"window":rows.len(),"partial":incomplete,"repeats":repeats,"by_rule":rules,"attention":due}),
        )
    }

    pub fn report(&self, last: u64) -> Result<Value> {
        let runs = self.traces(last)?;
        let now = crate::now_ms()?;
        let mut today = Period::default();
        let mut week = Period::default();
        let mut recent = Period::default();
        let mut previous = Period::default();
        let mut locations = Counts::new();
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
        let mut explicit_no_finding = 0u64;
        let mut no_call_errors = 0u64;
        let mut timeout_errors = 0u64;
        let mut silent_stream_errors = 0u64;
        let mut no_answer_errors = 0u64;
        let mut failed_duration_ms = 0u64;
        let mut failed_by_model = BTreeMap::<String, u64>::new();
        let mut landed_ids = BTreeSet::<u64>::new();
        let mut came_back_ids = BTreeSet::<u64>::new();
        let mut total_usd = 0.0_f64;
        for t in runs.iter().rev() {
            let id = t.run.id;
            let age = now.saturating_sub(t.started_ms);
            if t.started_ms / DAY == now / DAY {
                today.add(t)
            }
            if age < 7 * DAY {
                week.add(t)
            }
            if age < DAY {
                recent.add(t)
            } else if age < 4 * DAY {
                previous.add(t)
            }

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
                landed_ids.insert(id);
                if t.feedback == Some(Feedback::Regressed)
                    || t.delivery.as_ref().is_some_and(|d| {
                        d.gate == symbiote_core::accept::Gate::Failed && d.merged.is_some()
                    })
                {
                    came_back_ids.insert(id);
                }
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
                    failed_duration_ms =
                        failed_duration_ms.saturating_add(step.duration_ms.unwrap_or_default());
                    let completed_calls = if step.meter.calls.is_empty() {
                        usize::from(step.meter.input_tokens.is_some())
                    } else {
                        step.meter
                            .calls
                            .iter()
                            .filter(|c| c.input_tokens.is_some())
                            .count()
                    };
                    if completed_calls == 0 {
                        no_call_errors += 1;
                    }
                    match step.meter.reason.as_deref() {
                        Some("timeout" | "timed_out") => timeout_errors += 1,
                        Some("silent_stream") => silent_stream_errors += 1,
                        Some("expected_json" | "incomplete_inference" | "missing_model_output") => {
                            no_answer_errors += 1;
                        }
                        _ => {}
                    }
                    if let Some(m) = step
                        .meter
                        .model
                        .as_deref()
                        .or_else(|| step.meter.calls.last().and_then(|c| c.model.as_deref()))
                    {
                        *failed_by_model.entry(m.to_owned()).or_default() += 1;
                    }
                }
                if step.action == Action::Hunt && step.result == "no_finding" {
                    explicit_no_finding += 1;
                }
                if step.action == Action::Prove && step.result == "reproduced" {
                    proven += 1;
                    file.proven += 1;
                    if let Some(key) = &t.fingerprint {
                        distinct.insert(key);
                        let identity = (&t.run.base.branch, key);
                        if let Some(previous) = landed.get(&identity) {
                            came_back_ids.insert(*previous);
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
                let calls = if m.calls.is_empty() {
                    std::slice::from_ref(m)
                } else {
                    m.calls.as_slice()
                };
                for m in calls {
                    if let Some(model) = &m.model {
                        let performance = part.models.entry(model.clone()).or_default();
                        add(performance, "calls");
                        add(performance, m.reason.as_deref().unwrap_or(&step.result));
                        if let Some(reason) = &m.finish_reason {
                            add(performance, &format!("finish_{reason}"));
                        }
                        if let Some(nano) = m.estimated_nano_usd {
                            *performance.entry("estimated_nano_usd".into()).or_default() += nano;
                        }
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
                        total_usd += m
                            .reported_usd
                            .or_else(|| m.estimated_nano_usd.map(|n| n as f64 / 1e9))
                            .unwrap_or(0.0);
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
        let mut attention = std::collections::BTreeSet::new();
        let recurrence = self.recurrence(&runs, state.sequence > last)?;
        if recurrence["attention"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            attention.insert("recurring_rule");
        }
        let failed = runs
            .iter()
            .filter(|r| r.outcome.is_some())
            .take(10)
            .filter(|r| {
                matches!(
                    r.outcome,
                    Some(Outcome::Interrupted | Outcome::BaselineFailed)
                )
            })
            .count();
        if failed >= 5 {
            attention.insert("five_worker_failures");
        }
        if recent.estimated_nano_usd >= 10_000_000_000
            && previous.confirmed >= 10
            && recent.estimated_nano_usd as u128 * previous.confirmed as u128
                >= 2 * previous.estimated_nano_usd as u128 * recent.confirmed.max(1) as u128
        {
            attention.insert("cost_per_confirmation_doubled");
        }
        if state.suspended.is_some() {
            attention.insert("delivery_paused");
        }
        if !self.running()?
            && (!state.jobs.is_empty() || state.active.is_some() || self.automatic()?)
        {
            attention.insert("worker_stopped");
        }
        for r in runs
            .iter()
            .filter(|r| r.outcome == Some(Outcome::Landed))
            .take(50)
        {
            add(&mut locations, &r.run.target);
        }
        let seeds: Value = std::fs::read(self.state_dir.join("simulation.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if seeds["pending"] == true && !self.running()? {
            attention.insert("simulation_interrupted");
        }
        if seeds["failure"].is_object() {
            attention.insert("simulator_failure");
        }
        if seeds["escapes"].as_u64().unwrap_or_default()
            > seeds["escapes_seen"].as_u64().unwrap_or_default()
        {
            attention.insert("simulator_gap");
        }
        if !state.removed_checks.is_empty() {
            attention.insert("spec_or_test_removed");
        }
        let advisories: Value = std::fs::read(self.state_dir.join("advisories.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let reachable_advisories = advisories["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item["reachable"].as_bool() != Some(false))
                    .count()
            })
            .unwrap_or_default();
        if reachable_advisories > 0 {
            attention.insert("reachable_advisory");
        }
        let suggestions=attention.iter().map(|&code| (code, match code {
            "five_worker_failures"=>"Replay the first failed stage with its recorded input.",
            "cost_per_confirmation_doubled"=>"Compare model and retry costs for the two reporting periods.",
            "delivery_paused"=>"Reconcile the merged revision and its failed checks before the next delivery.",
            "simulator_failure"=>"Repeat the saved seed at its shortest failing step count.",
            "simulation_interrupted"=>"Reconcile the unfinished seed range and its VM time.",
            "simulator_gap"=>"Add a check for the surviving mutation and rerun it.",
            "recurring_rule"=>"Compare the repeated cases and propose one stronger regression check.",
            "spec_or_test_removed"=>"Inspect recently removed test or specification lines before accepting changes.",
            "reachable_advisory"=>"Upgrade locked dependencies with reachable or unverified published advisories.",
            _=>"Check the last controller event and outstanding work before restart.",
        })).collect::<BTreeMap<_,_>>();
        let landed_count = landed_ids.len() as u64;
        let came_back_count = came_back_ids.len() as u64;
        let durable_fixes = landed_count.saturating_sub(came_back_count);
        let verified_fixes = durable_fixes + ready.len() as u64;
        let stickiness_rate =
            (landed_count > 0).then(|| durable_fixes as f64 / landed_count as f64);
        let durable_fixes_per_usd = (total_usd > 0.0).then(|| durable_fixes as f64 / total_usd);
        let usd_per_durable_fix = (durable_fixes > 0).then(|| total_usd / durable_fixes as f64);
        let verified_fixes_per_usd = (total_usd > 0.0).then(|| verified_fixes as f64 / total_usd);
        let usd_per_verified_fix = (verified_fixes > 0).then(|| total_usd / verified_fixes as f64);
        for t in runs.iter() {
            if came_back_ids.contains(&t.run.id) {
                let age = now.saturating_sub(t.started_ms);
                if t.started_ms / DAY == now / DAY {
                    today.came_back += 1;
                }
                if age < 7 * DAY {
                    week.came_back += 1;
                }
            }
        }
        today.durable_fixes = today.landed.saturating_sub(today.came_back);
        week.durable_fixes = week.landed.saturating_sub(week.came_back);
        let north_star = json!({
            "total_usd": total_usd,
            "landed": landed_count,
            "ready": ready.len(),
            "came_back": came_back_count,
            "durable_fixes": durable_fixes,
            "verified_fixes": verified_fixes,
            "stickiness_rate": stickiness_rate,
            "durable_fixes_per_usd": durable_fixes_per_usd,
            "usd_per_durable_fix": usd_per_durable_fix,
            "verified_fixes_per_usd": verified_fixes_per_usd,
            "usd_per_verified_fix": usd_per_verified_fix,
        });
        let health = json!({
            "explicit_no_finding": explicit_no_finding,
            "no_call": no_call_errors,
            "timeout": timeout_errors,
            "silent_stream": silent_stream_errors,
            "no_answer": no_answer_errors,
            "failed_duration_ms": failed_duration_ms,
            "failed_by_model": failed_by_model,
        });
        Ok(json!({
            "north_star":north_star,"recurrence":recurrence,"suggestions":suggestions,"removed_checks":state.removed_checks,
            "health":health,"advisories":{"count":advisories["items"].as_array().map_or(0, Vec::len),"reachable":reachable_advisories},
            "partial_history":state.sequence>last && runs.last().is_some_and(|t|now.saturating_sub(t.started_ms)<7*DAY),
            "today_utc":today,"last_7_days":week,"attention":attention,"simulation":seeds,"sim_claims":state.sim_claims.len(),
        "jobs":state.jobs,"delivery":state.delivery,"queue":state.queue,"proven":state.proven,"sibling_seeds":state.sibling_seeds,"targets_last_50_landings":locations,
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
                Some(Outcome::Stale) if t.run.proposal.is_some() => "reverify",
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
        let state = self.state()?;
        let seeds: Value = std::fs::read(self.state_dir.join("simulation.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let simulator = json!({
            "escapes": seeds["escapes"].as_u64().unwrap_or_default(),
            "escape_shas": seeds.get("escape_shas").cloned().unwrap_or_else(|| json!([])),
            "failure": seeds.get("failure").cloned().unwrap_or(Value::Null),
            "queued_claims": state.sim_claims.len(),
        });
        let advisories: Value = std::fs::read(self.state_dir.join("advisories.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(json!({
            "current": current,
            "window": last,
            "active": state.active,
            "proven": state.proven,
            "simulator": simulator,
            "advisories": advisories.get("items").cloned().unwrap_or_else(|| json!([])),
            "items": items
        }))
    }
}

const DAY: u64 = 86_400_000;
#[derive(Default, Serialize)]
struct Period {
    started: u64,
    confirmed: u64,
    completed: u64,
    landed: u64,
    came_back: u64,
    durable_fixes: u64,
    estimated_nano_usd: u64,
    outcomes: Counts,
    confirmed_by_target: Counts,
}
impl Period {
    fn add(&mut self, trace: &crate::Trace) {
        self.started += 1;
        if let Some(outcome) = trace.outcome {
            self.completed += 1;
            self.landed += u64::from(outcome == Outcome::Landed);
            add(&mut self.outcomes, &name(outcome));
        }
        for stage in &trace.stages {
            if stage.action == Action::Judge && stage.result == "approved" {
                self.confirmed += 1;
                add(&mut self.confirmed_by_target, &trace.run.target);
            }
            let m = &stage.meter;
            let detail = if m.calls.is_empty() {
                std::slice::from_ref(m)
            } else {
                &m.calls
            };
            for bill in detail {
                self.estimated_nano_usd = self
                    .estimated_nano_usd
                    .saturating_add(bill.estimated_nano_usd.unwrap_or_default());
            }
        }
    }
}
