mod totals;
use crate::Repo;
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::{Action, Feedback, Outcome};
use totals::Totals;

type Counts = BTreeMap<String, u64>;

fn add(map: &mut Counts, key: &str) {
    let count = map.entry(key.to_string()).or_default();
    *count = count.saturating_add(1);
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
        const {
            assert!(ALERT <= WINDOW);
            assert!(WINDOW as u64 <= crate::journal::WINDOW_MAX);
        }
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
        assert!(rows.len() <= WINDOW);
        assert!(!incomplete || rows.len() < WINDOW);
        let mut rules = BTreeMap::<String, Vec<String>>::new();
        for (run, rule) in &rows {
            if !matches!(rule.as_str(), "" | "one_off" | "unclassified") {
                rules.entry(rule.clone()).or_default().push(run.clone());
            }
        }
        assert!(rules.values().all(|ids| !ids.is_empty()));
        let repeats = rules.values().map(|ids| ids.len() - 1).sum::<usize>();
        let due = rules
            .iter()
            .filter(|(_, ids)| ids.len() >= ALERT)
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        assert!(repeats + rules.len() <= rows.len());
        assert!(due.len() <= rows.len() / ALERT);
        Ok(json!({
            "window":rows.len(),"partial":incomplete,"repeats":repeats,
            "by_rule":rules,"attention":due
        }))
    }

    pub fn report(&self, last: u64) -> Result<Value> {
        let runs = self.traces(last)?;
        let now = crate::now_ms()?;
        let state = self.state()?;
        let totals = Totals::aggregate(&runs, now);
        let recurrence = self.recurrence(&runs, state.sequence > last)?;
        let mut attention = totals.attention(&runs, &recurrence);
        let seeds = self.simulation_status(&state, &mut attention)?;
        let advisories = self.advisory_status(&mut attention)?;
        let suggestions = suggestions(&attention);
        let partial = state.sequence > last
            && runs
                .last()
                .is_some_and(|t| now.saturating_sub(t.started_ms) < 7 * DAY);
        let mut locations = Counts::new();
        for r in runs
            .iter()
            .filter(|r| r.outcome == Some(Outcome::Landed))
            .take(50)
        {
            add(&mut locations, &r.run.target);
        }
        assert!(locations.values().sum::<u64>() <= 50);
        assert_eq!(suggestions.len(), attention.len());
        assert!(suggestions.keys().all(|key| attention.contains(key)));
        assert!(runs.len() as u64 <= last);
        let mut report = totals.summary();
        let status = json!({
            "recurrence":recurrence,"suggestions":suggestions,"removed_checks":state.removed_checks,
            "advisories":advisories,"partial_history":partial,
            "attention":attention,"simulation":seeds,"sim_claims":state.sim_claims.len(),
            "jobs":state.jobs,"landing":state.landing,
            "delivery":state.delivery,"queue":state.queue,
            "parked":state.parked().map(|r| r.ticket.id).collect::<Vec<_>>(),
            "proven":state.proven,"sibling_seeds":state.sibling_seeds,
            "targets_last_50_landings":locations,"imported":self.seed_overview()?,
            "window":{"requested":last,"traced":runs.len(),
                "untraced":state.sequence.min(last).saturating_sub(runs.len() as u64),
                "first_ms":runs.last().map(|t|t.started_ms),
                "latest_ms":runs.first().map(|t|t.started_ms)},
            "active":state.active,
        });
        if let (Value::Object(summary), Value::Object(extra)) = (&mut report, status) {
            assert!(extra.keys().all(|key| !summary.contains_key(key)));
            summary.extend(extra);
        }
        assert_eq!(report["window"]["traced"].as_u64(), Some(runs.len() as u64));
        assert!(report["north_star"].is_object());
        Ok(report)
    }

    fn simulation_status(
        &self,
        state: &crate::State,
        attention: &mut BTreeSet<&'static str>,
    ) -> Result<Value> {
        if state.suspended.is_some() {
            attention.insert("delivery_paused");
        }
        if !self.running()?
            && (!state.jobs.is_empty() || state.active.is_some() || self.automatic()?)
        {
            attention.insert("worker_stopped");
        }
        let seeds = self.read_status("simulation.json")?;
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
        if self.automatic()? && state.parked().next().is_some() {
            attention.insert("fix_parked");
        }
        if !state.removed_checks.is_empty() {
            attention.insert("spec_or_test_removed");
        }
        assert_eq!(
            attention.contains("delivery_paused"),
            state.suspended.is_some()
        );
        assert_eq!(
            attention.contains("spec_or_test_removed"),
            !state.removed_checks.is_empty()
        );
        assert_eq!(
            attention.contains("simulator_failure"),
            seeds["failure"].is_object()
        );
        Ok(seeds)
    }

    fn advisory_status(&self, attention: &mut BTreeSet<&'static str>) -> Result<Value> {
        let advisories = self.read_status("advisories.json")?;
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
        let count = advisories["items"].as_array().map_or(0, Vec::len);
        assert!(reachable_advisories <= count);
        Ok(json!({"count":count,"reachable":reachable_advisories}))
    }

    fn read_status(&self, name: &str) -> Result<Value> {
        const STATUS_BYTES_MAX: usize = 16 * 1024 * 1024;
        assert!(matches!(name, "simulation.json" | "advisories.json"));
        let path = self.state_dir.join(name);
        if !path.try_exists()? {
            return Ok(Value::Null);
        }
        let bytes = crate::learning::bounded(&path, STATUS_BYTES_MAX)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn suggestions(attention: &BTreeSet<&'static str>) -> BTreeMap<&'static str, &'static str> {
    attention.iter().map(|&code| (code, match code {
            "five_worker_failures"=>
                "Replay the first failed stage with its recorded input.",
            "cost_per_confirmation_doubled"=>
                "Compare model and retry costs for the two reporting periods.",
            "delivery_paused"=>
                "Reconcile the merged revision and its failed checks before the next delivery.",
            "fix_parked"=>
                "Repair the failing baseline checks so verified fixes can merge.",
            "simulator_failure"=>
                "Repeat the saved seed at its shortest failing step count.",
            "simulation_interrupted"=>
                "Reconcile the unfinished seed range and its VM time.",
            "simulator_gap"=>
                "Add a check for the surviving mutation and rerun it.",
            "recurring_rule"=>
                "Compare the repeated cases and propose one stronger regression check.",
            "spec_or_test_removed"=>
                "Inspect recently removed test or specification lines before accepting changes.",
            "reachable_advisory"=>
                "Upgrade locked dependencies with reachable or unverified published advisories.",
            _=>"Check the last controller event and outstanding work before restart.",
        })).collect::<BTreeMap<_,_>>()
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
                "changed":t.changed,"reason":reason,"outcome":t.outcome,
                "proposal":t.run.proposal,"delivery":t.delivery}),
            );
        }
        let state = self.state()?;
        let seeds = self.read_status("simulation.json")?;
        assert!(items.len() as u64 <= last);
        let simulator = json!({
            "escapes": seeds["escapes"].as_u64().unwrap_or_default(),
            "escape_shas": seeds.get("escape_shas").cloned().unwrap_or_else(|| json!([])),
            "failure": seeds.get("failure").cloned().unwrap_or(Value::Null),
            "queued_claims": state.sim_claims.len(),
        });
        let advisories = self.read_status("advisories.json")?;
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
    fn record_run(&mut self, trace: &crate::Trace) {
        self.started += 1;
        if let Some(outcome) = trace.outcome {
            assert!(self.completed < self.started);
            self.completed += 1;
            self.landed += u64::from(outcome == Outcome::Landed);
            add(&mut self.outcomes, &name(outcome));
        }
        assert!(self.landed <= self.completed);
        assert_eq!(
            self.outcomes.get("landed").copied().unwrap_or_default(),
            self.landed
        );
        for stage in trace.stages.iter().chain(&trace.prior_attempts) {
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
