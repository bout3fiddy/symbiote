use super::*;
use crate::{Trace, journal::Stage};
use symbiote_core::knobs::{KNOBS, SOURCES, Side};
use symbiote_core::standing::{Standings, weight};

#[derive(Default)]
pub(super) struct Totals<'a> {
    today: Period,
    week: Period,
    recent: Period,
    previous: Period,
    outcomes: Counts,
    files: BTreeMap<String, FileReport>,
    feedback: Counts,
    repeats: Vec<Value>,
    landed: BTreeMap<(&'a String, &'a String), u64>,
    landed_ids: BTreeSet<u64>,
    came_back_ids: BTreeSet<u64>,
    distinct: BTreeSet<&'a String>,
    elapsed: Vec<u64>,
    ready: Vec<u64>,
    differential_ready: u64,
    pending: Vec<u64>,
    proven: u64,
    cached: u64,
    proposals: u64,
    confirmed: u64,
    usage: UsageTotals,
    errors: Errors,
    trials: BTreeMap<&'a String, [Share; 2]>,
    standings: [Standings; 2],
}

#[derive(Default, Serialize)]
struct Share {
    hunts: u64,
    confirmed: u64,
    landed: u64,
    usd: f64,
    repairs: u64,
    repair_usd: f64,
}

#[derive(Default)]
struct UsageTotals {
    stages: BTreeMap<String, StageReport>,
    models: BTreeMap<String, Usage>,
    guards: Counts,
    checks: Counts,
    sandbox_calls: u64,
    sandbox_ms: u64,
    total_usd: f64,
}

#[derive(Default, Serialize)]
struct Errors {
    #[serde(skip)]
    failures: u64,
    explicit_no_finding: u64,
    #[serde(rename = "no_call")]
    no_call_errors: u64,
    #[serde(rename = "timeout")]
    timeout_errors: u64,
    #[serde(rename = "silent_stream")]
    silent_stream_errors: u64,
    #[serde(rename = "no_answer")]
    no_answer_errors: u64,
    failed_duration_ms: u64,
    failed_by_model: Counts,
}

impl<'a> Totals<'a> {
    fn rate(&mut self, trace: &Trace, now: u64) {
        let age_ms = now.saturating_sub(trace.finished_ms.unwrap_or(now));
        let weights = [1.0, weight(age_ms)];
        assert!(weights[1] <= weights[0]);
        for (standings, weight) in self.standings.iter_mut().zip(weights) {
            trace.rate(standings, weight);
        }
        let [all, recent] = &self.standings;
        assert_eq!(all.rows().count(), recent.rows().count());
    }

    pub(super) fn aggregate(runs: &'a [Trace], now: u64) -> Self {
        let mut totals = Self::default();
        for trace in runs.iter().rev() {
            let (confirmed, usd) = (totals.confirmed, totals.usage.total_usd);
            totals.record(trace, now);
            totals.rate(trace, now);
            totals.findings(trace);
            let (mut repairs, mut repair_usd) = (0, 0.0);
            for stage in trace.stages.iter().chain(&trace.prior_attempts) {
                let spent = totals.usage.total_usd;
                totals.errors.record(stage);
                totals.usage.record(stage);
                if stage.action == Action::Repair {
                    repairs += 1;
                    repair_usd += totals.usage.total_usd - spent;
                }
            }
            if let Some(turn) = &trace.trial {
                let sides = totals.trials.entry(&turn.trial).or_default();
                let share = &mut sides[usize::from(turn.side == Side::B)];
                share.hunts += u64::from(trace.stages.iter().any(|s| s.action == Action::Hunt));
                share.confirmed += totals.confirmed - confirmed;
                share.landed += u64::from(trace.outcome == Some(Outcome::Landed));
                share.usd += totals.usage.total_usd - usd;
                share.repairs += repairs;
                share.repair_usd += repair_usd;
            }
        }
        let count = runs.len() as u64;
        assert!(totals.proposals <= count);
        assert!(totals.feedback.values().sum::<u64>() <= count);
        assert!(totals.cached <= count);
        assert!(totals.ready.len() + totals.landed.len() <= runs.len());
        assert!(totals.pending.len() + totals.ready.len() <= runs.len());
        assert_eq!(
            totals.files.values().map(|f| f.proposed).sum::<u64>(),
            totals.proposals
        );
        assert_eq!(
            totals.files.values().map(|f| f.landed).sum::<u64>(),
            totals.landed_ids.len() as u64
        );
        assert_eq!(
            totals.files.values().map(|f| f.proven).sum::<u64>(),
            totals.proven
        );
        assert!(totals.errors.failed_by_model.values().sum::<u64>() <= totals.errors.failures);
        assert!(totals.distinct.len() as u64 <= totals.proven);
        assert!(totals.repeats.len() as u64 <= totals.proven);
        assert!(totals.week.started <= count);
        assert!(totals.recent.started + totals.previous.started <= totals.week.started);
        assert!(totals.today.started <= totals.recent.started);
        assert!(totals.today.landed <= totals.week.landed);
        assert!(totals.week.landed <= totals.landed_ids.len() as u64);
        assert_eq!(
            totals.week.confirmed_by_target.values().sum::<u64>(),
            totals.week.confirmed
        );
        totals.elapsed.sort_unstable();
        totals.durability(runs, now);
        assert_eq!(totals.elapsed.len() + totals.pending.len(), runs.len());
        assert_eq!(totals.outcomes.values().sum::<u64>(), runs.len() as u64);
        assert_eq!(
            totals.files.values().map(|f| f.rounds).sum::<u64>(),
            runs.len() as u64
        );
        totals
    }

    fn record(&mut self, t: &Trace, now: u64) {
        let id = t.run.id;
        let age = now.saturating_sub(t.started_ms);
        if t.started_ms / DAY == now / DAY {
            self.today.record_run(t)
        }
        if age < 7 * DAY {
            self.week.record_run(t)
        }
        if age < DAY {
            self.recent.record_run(t)
        } else if age < 4 * DAY {
            self.previous.record_run(t)
        }

        let file = self.files.entry(t.run.target.clone()).or_default();
        assert!(file.last_run < id);
        file.last_run = id;
        file.rounds += 1;
        let outcome = name(t.outcome);
        add(&mut self.outcomes, &outcome);
        add(&mut file.outcomes, &outcome);
        if t.cached {
            self.cached += 1;
        }
        if let Some(end) = t.finished_ms {
            self.elapsed.push(end.saturating_sub(t.started_ms));
        } else {
            self.pending.push(id);
        }
        if t.outcome == Some(Outcome::Ready) {
            self.ready.push(id);
            if t.final_verification()
                .is_some_and(|s| s.meter.differential_pass)
            {
                self.differential_ready += 1;
            }
        }
        if t.run.proposal.is_some() {
            self.proposals += 1;
            file.proposed += 1;
        }
        if let Some(value) = t.feedback {
            add(&mut self.feedback, &name(value));
            file.reported_regressions += u64::from(value == Feedback::Regressed);
        }
        if t.outcome == Some(Outcome::Landed) {
            file.landed += 1;
            self.landed_ids.insert(id);
            if t.feedback == Some(Feedback::Regressed)
                || t.delivery
                    .as_ref()
                    .is_some_and(crate::acceptance::Receipt::broke_main)
            {
                self.came_back_ids.insert(id);
            }
        }
        assert!(file.proposed <= file.rounds);
        assert!(file.landed <= file.rounds);
        assert!(file.reported_regressions <= file.rounds);
        assert_eq!(file.rounds, file.outcomes.values().sum::<u64>());
    }

    fn findings(&mut self, t: &'a Trace) {
        let id = t.run.id;
        let file = self.files.get_mut(&t.run.target).expect("recorded file");
        for step in &t.stages {
            if step.action == Action::Prove && step.result == "reproduced" {
                self.proven += 1;
                file.proven += 1;
                if let Some(key) = &t.fingerprint {
                    self.distinct.insert(key);
                    let identity = (&t.run.base.branch, key);
                    if let Some(previous) = self.landed.get(&identity) {
                        self.came_back_ids.insert(*previous);
                        self.repeats
                            .push(json!({"previous":previous,"repeated":id,"target":t.run.target}));
                    }
                    if t.outcome == Some(Outcome::Landed) {
                        self.landed.insert(identity, id);
                    }
                }
            }
            if step.action == Action::Judge && step.result == "approved" {
                self.confirmed += 1;
            }
        }
        assert!(self.distinct.len() as u64 <= self.proven);
    }

    fn durability(&mut self, runs: &[Trace], now: u64) {
        for t in runs.iter() {
            if self.came_back_ids.contains(&t.run.id) {
                let age = now.saturating_sub(t.started_ms);
                if t.started_ms / DAY == now / DAY {
                    self.today.came_back += 1;
                }
                if age < 7 * DAY {
                    self.week.came_back += 1;
                }
            }
        }
        self.today.durable_fixes = self.today.landed.saturating_sub(self.today.came_back);
        self.week.durable_fixes = self.week.landed.saturating_sub(self.week.came_back);
        assert!(self.came_back_ids.is_subset(&self.landed_ids));
        assert_eq!(
            self.today.landed,
            self.today.durable_fixes + self.today.came_back
        );
        assert_eq!(
            self.week.landed,
            self.week.durable_fixes + self.week.came_back
        );
        assert!(self.week.came_back <= self.came_back_ids.len() as u64);
        assert!(self.ready.iter().all(|id| !self.landed_ids.contains(id)));
        assert!(self.today.durable_fixes <= self.week.durable_fixes);
    }

    pub(super) fn attention(&self, runs: &[Trace], recurrence: &Value) -> BTreeSet<&'static str> {
        let mut attention = std::collections::BTreeSet::new();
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
        assert!(failed <= 10);
        assert!(recurrence["attention"].is_array());
        if failed >= 5 {
            attention.insert("five_worker_failures");
        }
        if self.recent.estimated_nano_usd >= 10_000_000_000
            && self.previous.confirmed >= 10
            && self.recent.estimated_nano_usd as u128 * self.previous.confirmed as u128
                >= 2 * self.previous.estimated_nano_usd as u128
                    * self.recent.confirmed.max(1) as u128
        {
            attention.insert("cost_per_confirmation_doubled");
        }
        attention
    }

    fn north_star(&self) -> Value {
        let total_usd = self.usage.total_usd;
        let landed_count = self.landed_ids.len() as u64;
        let came_back_count = self.came_back_ids.len() as u64;
        let durable_fixes = landed_count.saturating_sub(came_back_count);
        assert!(self.differential_ready <= self.ready.len() as u64);
        let verified_fixes = durable_fixes + self.ready.len() as u64 - self.differential_ready;
        let stickiness_rate =
            (landed_count > 0).then(|| durable_fixes as f64 / landed_count as f64);
        let durable_fixes_per_usd = (total_usd > 0.0).then(|| durable_fixes as f64 / total_usd);
        let usd_per_durable_fix = (durable_fixes > 0).then(|| total_usd / durable_fixes as f64);
        let verified_fixes_per_usd = (total_usd > 0.0).then(|| verified_fixes as f64 / total_usd);
        let usd_per_verified_fix = (verified_fixes > 0).then(|| total_usd / verified_fixes as f64);
        assert!(durable_fixes <= landed_count);
        assert!(verified_fixes >= durable_fixes);
        assert_eq!(durable_fixes + came_back_count, landed_count);
        assert_eq!(
            verified_fixes + came_back_count + self.differential_ready,
            self.ready.len() as u64 + landed_count
        );
        assert!(stickiness_rate.is_none_or(|rate| (0.0..=1.0).contains(&rate)));
        assert_eq!(usd_per_verified_fix.is_some(), verified_fixes > 0);
        assert_eq!(usd_per_durable_fix.is_some(), durable_fixes > 0);
        json!({
            "total_usd": total_usd,
            "landed": landed_count,
            "ready": self.ready.len(),
            "differential_ready": self.differential_ready,
            "came_back": came_back_count,
            "durable_fixes": durable_fixes,
            "verified_fixes": verified_fixes,
            "stickiness_rate": stickiness_rate,
            "durable_fixes_per_usd": durable_fixes_per_usd,
            "usd_per_durable_fix": usd_per_durable_fix,
            "verified_fixes_per_usd": verified_fixes_per_usd,
            "usd_per_verified_fix": usd_per_verified_fix,
        })
    }

    fn standings(&self) -> Value {
        let [all, recent] = &self.standings;
        let mut jobs = BTreeMap::<Action, BTreeMap<&str, Value>>::new();
        for ((job, model, tally, _), now) in all.rows().zip(recent.rows()) {
            assert_eq!((job, model), (now.0, now.1));
            let of = |kind: usize| json!({"tries":tally.tries[kind],"right":tally.right[kind]});
            let row = json!({"sound":of(1),"unsound":of(0),"usd":tally.usd,"worth":now.3});
            let earlier = jobs.entry(job).or_default().insert(model, row);
            assert!(earlier.is_none());
        }
        json!(jobs)
    }

    pub(super) fn summary(&self) -> Value {
        let elapsed = &self.elapsed;
        let percentile = |p: usize| {
            elapsed
                .get((p * elapsed.len()).div_ceil(100).saturating_sub(1))
                .copied()
        };
        assert!(elapsed.is_sorted());
        assert_eq!(percentile(50).is_none(), elapsed.is_empty());
        assert!(percentile(50) <= percentile(95));
        let usage = &self.usage;
        json!({
            "north_star":self.north_star(),"health":self.errors,
            "today_utc":self.today,"last_7_days":self.week,
            "pending":self.pending,"ready":self.ready,
            "outcomes":self.outcomes,"feedback":self.feedback,
            "reproduced":self.proven,"distinct_probes_reproduced":self.distinct.len(),
            "judge_approved":self.confirmed,"proposals":self.proposals,
            "guard_replays":usage.guards,"same_probe_after_land":self.repeats,
            "round_duration_ms":{"p50":percentile(50),"p95":percentile(95)},
            "baseline_cache_hits":self.cached,"worker_errors":self.errors.failures,
            "sandbox_dispatches":usage.sandbox_calls,"sandbox_wall_ms":usage.sandbox_ms,
            "check_failures":usage.checks,"stages":usage.stages,
            "models":usage.models,"targets":self.files,
            "standings":self.standings(),"knobs":KNOBS,
            "knob_sources":BTreeMap::from(SOURCES),"trials":self.trials
        })
    }
}

impl Errors {
    fn record(&mut self, step: &Stage) {
        if step.result == "error" {
            let own = |c: &&crate::Meter| c.reason.as_deref() != Some("discarded");
            self.failures += 1;
            self.failed_duration_ms = self
                .failed_duration_ms
                .saturating_add(step.duration_ms.unwrap_or_default());
            let completed_calls = if step.meter.calls.is_empty() {
                usize::from(step.meter.input_tokens.is_some())
            } else {
                step.meter
                    .calls
                    .iter()
                    .filter(own)
                    .filter(|c| c.input_tokens.is_some())
                    .count()
            };
            if completed_calls == 0 {
                self.no_call_errors += 1;
            }
            match step.meter.reason.as_deref() {
                Some("timeout" | "timed_out") => self.timeout_errors += 1,
                Some("silent_stream") => self.silent_stream_errors += 1,
                Some("expected_json" | "incomplete_inference" | "missing_model_output") => {
                    self.no_answer_errors += 1;
                }
                _ => {}
            }
            if let Some(m) = step
                .meter
                .model
                .as_deref()
                .or_else(|| step.meter.calls.iter().rfind(own)?.model.as_deref())
            {
                *self.failed_by_model.entry(m.to_owned()).or_default() += 1;
            }
        }
        if step.action == Action::Hunt && step.result == "no_finding" {
            self.explicit_no_finding += 1;
        }
        assert!(self.no_call_errors <= self.failures);
        assert!(
            self.timeout_errors + self.no_answer_errors + self.silent_stream_errors
                <= self.failures
        );
    }
}

impl UsageTotals {
    fn record(&mut self, step: &Stage) {
        let part = self.stages.entry(name(step.action)).or_default();
        part.attempts += 1;
        add(&mut part.outcomes, &step.result);
        if let Some(ms) = step.duration_ms {
            part.measured += 1;
            part.duration_ms = part.duration_ms.saturating_add(ms);
        }
        if matches!(
            step.action,
            Action::Baseline | Action::Prove | Action::Verify
        ) {
            self.sandbox_calls += 1;
            self.sandbox_ms = self
                .sandbox_ms
                .saturating_add(step.duration_ms.unwrap_or_default());
        }
        let m = &step.meter;
        for status in m.guards.values() {
            add(&mut self.guards, status);
        }
        if let Some(r) = &m.reason {
            add(&mut part.reasons, r);
        }
        for c in &m.checks {
            if matches!(c.phase.as_str(), "setup" | "check") && c.code != 0 {
                add(
                    &mut self.checks,
                    &format!("{}[{}] exit {}", c.phase, c.index, c.code),
                );
            }
        }
        for meter in m.bills() {
            if let Some(model) = &meter.model {
                let performance = part.models.entry(model.clone()).or_default();
                let cost = self.models.entry(model.clone()).or_default();
                self.total_usd += cost.bill(meter, performance, &step.result);
            }
        }
        assert!(part.measured <= part.attempts);
        assert_eq!(part.attempts, part.outcomes.values().sum::<u64>());
    }
}

impl Usage {
    fn bill(&mut self, m: &crate::Meter, performance: &mut Counts, result: &str) -> f64 {
        add(performance, "calls");
        add(performance, m.reason.as_deref().unwrap_or(result));
        if let Some(reason) = &m.finish_reason {
            add(performance, &format!("finish_{reason}"));
        }
        if let Some(nano) = m.estimated_nano_usd {
            let total = performance.entry("estimated_nano_usd".into()).or_default();
            *total = total.saturating_add(nano);
        }
        self.calls += 1;
        if let (Some(input), Some(output)) = (m.input_tokens, m.output_tokens) {
            self.metered_calls += 1;
            self.input_tokens += u64::from(input);
            self.cached_tokens += u64::from(m.cached_tokens.unwrap_or_default());
            self.output_tokens += u64::from(output);
        }
        if let Some(nano) = m.estimated_nano_usd {
            self.estimated_calls += 1;
            *self.estimated_usd.get_or_insert(0.0) += nano as f64 / 1e9;
        }
        if let Some(usd) = m.reported_usd {
            self.priced_calls += 1;
            *self.known_usd.get_or_insert(0.0) += usd;
        }
        assert!(self.metered_calls <= self.calls);
        assert!(self.estimated_calls <= self.calls);
        assert!(self.priced_calls <= self.calls);
        assert_eq!(self.estimated_usd.is_some(), self.estimated_calls > 0);
        assert_eq!(self.known_usd.is_some(), self.priced_calls > 0);
        m.reported_usd
            .or_else(|| m.estimated_nano_usd.map(|n| n as f64 / 1e9))
            .unwrap_or(0.0)
    }
}
