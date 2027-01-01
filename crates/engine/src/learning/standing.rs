use super::{Proven, proven::UNTESTED};
use crate::{
    Meter, Trace,
    acceptance::Receipt,
    journal::{STAGES_MAX, Stage},
};
use std::collections::BTreeSet;
use symbiote_core::accept::Gate;
use symbiote_core::standing::{Fate, Standings, Truth};
use symbiote_core::{Action, Feedback, Outcome};

fn vote(job: Action, call: &Meter) -> Option<(&str, Option<bool>)> {
    assert!(call.calls.is_empty());
    let model = call.model.as_deref()?;
    let vote = match call.reason.as_deref()? {
        "approved" => Some(true),
        "rejected" => Some(false),
        "invalid_vote" => None,
        _ => return None,
    };
    assert!(!model.is_empty());
    let resumed = job == Action::Review && vote.is_some() && call.started_ms.is_some();
    (resumed || call.input_tokens.is_some()).then_some((model, vote))
}

fn heard(stage: &Stage) -> Vec<(&str, Option<bool>)> {
    let meter = &stage.meter;
    assert_ne!(stage.action, Action::Hunt);
    let mut voters = BTreeSet::new();
    let heard = match stage.action {
        _ if stage.result == "error" => vec![],
        Action::Judge | Action::Review => meter
            .calls
            .iter()
            .filter_map(|call| vote(stage.action, call))
            .filter(|(model, _)| voters.insert(*model))
            .collect(),
        _ => meter.model.iter().map(|m| (&**m, Some(true))).collect(),
    };
    assert!(heard.len() <= meter.bills().len());
    heard
}

fn asked(stage: &Stage) -> BTreeSet<&str> {
    let is_own = |call: &&Meter| match call.reason.as_deref() {
        Some("discarded" | "not_asked") => false,
        Some("approved" | "rejected") => call.input_tokens.is_some(),
        _ => true,
    };
    let own = stage.meter.bills().iter().filter(is_own);
    let mut asked: BTreeSet<_> = own.filter_map(|call| call.model.as_deref()).collect();
    for call in stage.meter.bills().iter().filter(|call| !is_own(call)) {
        let is_vote = call.reason.as_deref() != Some("discarded");
        call.model
            .as_deref()
            .filter(|_| is_vote)
            .map(|model| asked.remove(model));
    }
    assert!(asked.len() <= stage.meter.bills().len());
    assert!(!asked.contains(""));
    asked
}

fn is_dead(stage: &Stage, model: &str) -> bool {
    assert!(!model.is_empty());
    let bills = stage.meter.bills();
    assert!(!bills.is_empty());
    bills.iter().any(|call| {
        call.stalled
            && call.model.as_deref() == Some(model)
            && call.reason.as_deref() != Some("discarded")
    })
}

fn is_failed_hunt(stage: &Stage) -> bool {
    let is_own = matches!(
        stage.meter.reason.as_deref(),
        Some(
            "expected_json"
                | "incomplete_inference"
                | "invalid_finding"
                | "invalid_claim"
                | "invalid_title"
                | "invalid_probe"
                | "invalid_page_offset"
                | "invalid_context_slot"
                | "repeated_page"
                | "repeated_search"
                | "invalid_search_query"
                | "invalid_tool_arguments"
                | "unknown_tool"
                | "missing_model_output"
                | "context_full"
        )
    );
    stage.action == Action::Hunt && is_own
}

fn drafted(later: &[Stage], fate: Fate) -> Truth {
    assert!(later.len() < STAGES_MAX);
    assert!(fate.is_real || !fate.is_landed);
    let mut own = later
        .iter()
        .take_while(|stage| stage.action != Action::Repair);
    let held = fate.proves(Action::Repair, true);
    let verdict = own.find_map(|stage| match (stage.action, &*stage.result) {
        (Action::Verify, "checks_failed" | "probe_failed" | "rejected") => {
            Some(Truth::Shown(false))
        }
        (Action::Review, "error" | "interrupted") => None,
        (Action::Review, "approved") => Some(held),
        (Action::Review, _) if stage.is_vetoed() && stage.votes("approved") > 0 => {
            Some(Truth::Open)
        }
        (Action::Review, _) if stage.is_refusal() => Some(Truth::Shown(false)),
        _ => None,
    });
    verdict.unwrap_or(Truth::Open)
}

impl Stage {
    fn opening(&self) -> Option<(&str, Option<bool>, u64, f64)> {
        let calls = &self.meter.calls;
        let fresh = |call: &Meter| call.input_tokens.is_some() && call.started_ms.is_some();
        if self.action != Action::Review || !self.is_done() || !calls.iter().all(fresh) {
            return None;
        }
        let seats = calls.chunk_by(|a, b| a.model == b.model);
        let start = |seat: &&[Meter]| seat.iter().filter_map(|call| call.started_ms).min();
        let seat = seats.min_by_key(start)?;
        let vote = seat.last()?;
        let mut cost = 0_u64;
        let mut end = 0;
        let mut work = [None; 2];
        for call in seat {
            let question = match call.summary.as_deref()?.split_whitespace().next()? {
                "review_changes" => 0,
                "review_open" => 1,
                _ => return None,
            };
            let duration = call.duration_ms?;
            cost = cost.saturating_add(call.charged()?);
            end = end.max(call.started_ms?.saturating_add(duration));
            let ms = duration.saturating_sub(call.wait_ms.unwrap_or(0));
            let total = work[question].get_or_insert(0_u64);
            *total = total.saturating_add(ms);
        }
        let minutes = work[0]?.max(work[1]?) as f64 / 60_000.0;
        assert!(seat.len() >= 2);
        assert!(minutes.is_finite() && minutes >= 0.0);
        let refused = self.is_refusal() && vote.reason.as_deref() == Some("rejected");
        let others = calls.iter().filter(|c| c.model != vote.model);
        let stop = match others.filter_map(|c| c.started_ms).min() {
            None => Some(refused),
            Some(next) if refused && next <= end => None,
            Some(_) => Some(false),
        };
        Some((vote.model.as_deref()?, stop, cost, minutes))
    }

    fn votes(&self, word: &str) -> usize {
        assert!(matches!(word, "approved" | "rejected"));
        let calls = self.meter.calls.iter();
        let votes = calls.filter(|call| call.reason.as_deref() == Some(word));
        votes
            .filter_map(|call| call.model.as_ref())
            .collect::<BTreeSet<_>>()
            .len()
    }

    fn is_vetoed(&self) -> bool {
        self.is_refusal() && self.votes("rejected") == 1
    }
}

impl Trace {
    pub(crate) fn fate(&self, proven: &Proven) -> Fate {
        let has_landed = self.outcome == Some(Outcome::Landed);
        let is_real = has_landed || self.run.bug.is_some_and(|bug| proven.bugs.contains(&bug));
        let is_landed = has_landed && !self.delivery.as_ref().is_some_and(Receipt::is_suspect);
        let is_red = |receipt: &Receipt| {
            let is_shown = receipt.gate == Gate::Failed || receipt.note.is_some();
            let is_refused = receipt.outcome == Outcome::Rejected && is_shown;
            assert!(!is_refused || receipt.merged.is_none());
            is_refused || receipt.broke_main()
        };
        assert!(self.outcome.is_none() || self.finished_ms.is_some());
        Fate {
            is_real,
            is_landed,
            is_false: self.feedback == Some(Feedback::FalsePositive),
            is_broken: self.feedback == Some(Feedback::Regressed)
                || proven.flawed.contains(&self.run.id)
                || self.delivery.as_ref().is_some_and(is_red),
        }
    }

    pub(crate) fn hunted(&self, proven: &Proven) -> Option<(&String, Truth)> {
        if self.has_listed() {
            return None;
        }
        let is_first = |s: &&Stage| matches!(s.action, Action::Hunt | Action::Prove);
        let first = self.stages.iter().find(is_first)?;
        let has_votes = self.stages.iter().any(|s| s.action == Action::Judge);
        let is_over = !matches!(self.outcome, None | Some(Outcome::Duplicate));
        let truth = match self.fate(proven).proves(Action::Hunt, true) {
            Truth::Open if is_over && !has_votes => Truth::Shown(false),
            truth => truth,
        };
        let is_silent = |call: &&Meter| call.reason.as_deref() == Some("no_answer");
        let silent = first.meter.calls.iter().find(is_silent);
        let is_missed = truth == Truth::Shown(false);
        let hunter = silent.filter(|_| is_missed).unwrap_or(&first.meter);
        assert!(self.outcome.is_none() || self.finished_ms.is_some());
        let is_counted = match self.outcome {
            _ if truth == Truth::Shown(true) => true,
            Some(Outcome::Interrupted) => self.stages.iter().any(is_failed_hunt),
            Some(Outcome::Stale) => false,
            _ => true,
        };
        let model = hunter.model.as_ref()?;
        (first.action == Action::Hunt && is_counted).then_some((model, truth))
    }

    pub(crate) fn rate(&self, standings: &mut Standings, weight: f64, proven: &Proven) {
        assert!((0.0..=1.0).contains(&weight));
        if self.harness_epoch < symbiote_core::HARNESS_EPOCH {
            return;
        }
        self.bill(standings, weight);
        if let Some((model, truth)) = self.hunted(proven) {
            let is_right = truth == Truth::Shown(true);
            standings.tried(Action::Hunt, model, truth, is_right, weight);
        }
        let fate = self.fate(proven);
        for stages in [&self.stages, &self.prior_attempts] {
            for (at, stage) in stages.iter().enumerate() {
                if self.is_second_look(stage) {
                    continue;
                }
                let job = stage.action;
                if let Some((model, stop, cost, minutes)) = stage.opening() {
                    standings.reviewed(model, stop, cost, minutes);
                }
                let is_vetoed = stage.is_vetoed();
                let is_refused = !is_vetoed && stage.is_refusal();
                let confidence = if is_refused { UNTESTED } else { 1.0 };
                let paused = stage.meter.reason.as_deref() == Some("provider_budget_paused");
                let later = &stages[at + 1..];
                let replaced = || {
                    later
                        .iter()
                        .any(|s| s.action == Action::Hunt && s.result == "found")
                };
                let truth = match (job, &*stage.result) {
                    (_, "interrupted") => continue,
                    (Action::Review | Action::Derive, "error") if paused => continue,
                    (Action::Repair, "no_valid_edit") => Truth::Shown(false),
                    (Action::Repair, _) => drafted(later, fate),
                    (Action::Judge, "invalid_probe") if replaced() => Truth::Open,
                    (Action::Review, "approved") if self.is_undone(later) => Truth::Open,
                    _ if is_vetoed => Truth::Open,
                    _ if is_refused => Truth::Shown(false),
                    (Action::Judge | Action::Review, end) => fate.proves(job, end == "approved"),
                    (job, _) if job.is_front() => Truth::Open,
                    _ => continue,
                };
                let heard = heard(stage);
                let model = &stage.meter.model;
                if self.outcome != Some(Outcome::Written) {
                    standings.weighted_votes(job, &heard, truth, weight, confidence);
                }
                let is_silent = |model: &&str| !heard.iter().any(|(known, _)| known == model);
                let last = stage.meter.bills().last().expect("at least one bill");
                let reviewed = job == Action::Derive && last.model != *model;
                for model in asked(stage).into_iter().filter(is_silent) {
                    if reviewed && stage.meter.model.as_deref() == Some(model) {
                        continue;
                    }
                    if reviewed && stage.result != "error" && last.model.as_deref() == Some(model) {
                        standings.tried(job, model, Truth::Open, false, weight);
                    } else {
                        standings.unanswered(job, model, weight, confidence, is_dead(stage, model));
                    }
                }
            }
        }
    }

    fn is_second_look(&self, stage: &Stage) -> bool {
        assert!(stage.started_ms > 0);
        let published = self.stages.iter().rfind(|s| s.action == Action::Publish);
        let is_late = published.is_some_and(|own| stage.started_ms > own.started_ms);
        assert!(!is_late || self.outcome.is_some());
        is_late && stage.action == Action::Review
    }

    fn is_undone(&self, later: &[Stage]) -> bool {
        assert!(later.len() < STAGES_MAX);
        let mut draft = later.iter().take_while(|s| s.action != Action::Repair);
        let last = self.prior_attempts.last();
        let last = last.filter(|s| self.is_second_look(s) && s.is_refusal());
        self.outcome == Some(Outcome::Rejected) && last.is_some() || draft.any(Stage::is_refusal)
    }

    fn bill(&self, standings: &mut Standings, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        let stages = self.stages.iter().chain(&self.prior_attempts);
        let stages = stages.filter(|s| !self.is_second_look(s));
        for (action, bill) in stages.flat_map(|s| s.meter.bills().iter().map(|b| (s.action, b))) {
            let Some(model) = &bill.model else { continue };
            let is_side_work = bill.reason.as_deref() == Some("discarded");
            let job = match action {
                Action::Judge if is_side_work => Action::Repair,
                Action::Repair if is_side_work => Action::Review,
                action => action,
            };
            let nano_usd = bill.charged().unwrap_or_default();
            standings.spent(job, model, nano_usd, weight);
            let is_cut_off = bill.reason.as_deref() == Some("interrupted");
            if job != Action::Hunt && !is_cut_off {
                let whole_ms = bill.duration_ms.unwrap_or_default();
                let own_ms = whole_ms.saturating_sub(bill.wait_ms.unwrap_or_default());
                standings.took(job, model, own_ms as f64 / 60_000.0, weight);
            }
        }
    }
}
