use crate::{Meter, Trace, journal::Stage};
use symbiote_core::standing::{Fate, Standings, Truth};
use symbiote_core::{Action, Feedback, Outcome};

fn vote(call: &Meter) -> Option<(&str, Option<bool>)> {
    assert!(call.calls.is_empty());
    let model = call.model.as_deref()?;
    let vote = match call.reason.as_deref()? {
        "approved" => Some(true),
        "rejected" => Some(false),
        "invalid_vote" => None,
        _ => return None,
    };
    assert!(!model.is_empty());
    call.input_tokens.map(|_| (model, vote))
}

fn model_self_failure(trace: &Trace) -> bool {
    let reason = trace
        .stages
        .last()
        .and_then(|s| s.meter.reason.as_deref())
        .or_else(|| {
            trace
                .stages
                .iter()
                .find(|s| s.action == Action::Hunt)
                .and_then(|s| s.meter.reason.as_deref())
        });
    matches!(
        reason,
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
                | "invalid_edit"
        )
    )
}

impl Trace {
    pub(crate) fn hunted(&self) -> Option<(&String, bool)> {
        let outcome = self.outcome?;
        let is_first = |s: &&Stage| matches!(s.action, Action::Hunt | Action::Prove);
        let first = self.stages.iter().find(is_first)?;
        let is_judged = |s: &Stage| s.action == Action::Judge && s.result == "approved";
        let is_confirmed = self.stages.iter().any(is_judged)
            && self.feedback != Some(Feedback::FalsePositive)
            && !matches!(outcome, Outcome::Declined | Outcome::Interrupted);
        let is_silent = |call: &&Meter| call.reason.as_deref() == Some("no_answer");
        let silent = first.meter.calls.iter().find(is_silent);
        let hunter = silent.filter(|_| !is_confirmed).unwrap_or(&first.meter);
        assert!(self.finished_ms.is_some());
        let is_counted = match outcome {
            Outcome::Interrupted => model_self_failure(self),
            Outcome::Stale => false,
            _ => true,
        };
        let model = hunter.model.as_ref()?;
        (first.action == Action::Hunt && is_counted).then_some((model, is_confirmed))
    }

    pub(crate) fn rate(&self, standings: &mut Standings, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        if self.harness_epoch < symbiote_core::HARNESS_EPOCH {
            return;
        }
        self.bill(standings, weight);
        let Some(outcome) = self.outcome else { return };
        if let Some((model, is_confirmed)) = self.hunted() {
            let truth = Truth::Shown(true);
            standings.tried(Action::Hunt, model, truth, is_confirmed, weight);
        }
        let broke_main = crate::acceptance::Receipt::broke_main;
        let fate = Fate {
            outcome,
            is_false: self.feedback == Some(Feedback::FalsePositive),
            came_back: self.feedback == Some(Feedback::Regressed)
                || self.delivery.as_ref().is_some_and(broke_main),
        };
        let is_lost = |stage: &&Stage| matches!(&*stage.result, "error" | "interrupted");
        let is_passed = |stage: &Stage| stage.result == "approved";
        let is_vote = |stage: &&Stage| matches!(stage.action, Action::Judge | Action::Review);
        let earlier = self.prior_attempts.iter().filter(is_vote);
        let stages = self.stages.iter().rev().chain(earlier);
        let mut next: Option<&Stage> = None;
        for stage in stages.filter(|stage| !is_lost(stage)) {
            let (job, meter) = (stage.action, &stage.meter);
            let is_open = next.is_none() && outcome == Outcome::Interrupted;
            let is_approved = match job {
                Action::Judge | Action::Review => is_passed(stage),
                Action::Repair => next.is_some_and(|s| s.action == Action::Review && is_passed(s)),
                _ => continue,
            };
            next = Some(stage);
            let truth = fate.proves(job, is_approved);
            if job != Action::Repair {
                let votes: Vec<_> = meter.calls.iter().filter_map(vote).collect();
                standings.voted(job, &votes, truth, weight);
            } else if let Some(model) = &meter.model {
                let truth = if is_open { Truth::Open } else { truth };
                let is_right = truth == Truth::Shown(true);
                standings.tried(job, model, truth, is_right, weight);
            }
        }
    }

    fn bill(&self, standings: &mut Standings, weight: f64) {
        assert!((0.0..=1.0).contains(&weight));
        let stages = self.stages.iter().chain(&self.prior_attempts);
        for (action, bill) in stages.flat_map(|s| s.meter.bills().iter().map(|b| (s.action, b))) {
            let Some(model) = &bill.model else { continue };
            let is_side_work = bill.reason.as_deref() == Some("discarded");
            let job = match action {
                Action::Judge if is_side_work => Action::Repair,
                Action::Repair if is_side_work => Action::Review,
                action => action,
            };
            let nano_usd = bill.estimated_nano_usd.unwrap_or_default();
            standings.spent(job, model, nano_usd, weight);
            if job == Action::Repair && bill.reason.as_deref() == Some("no_answer") {
                standings.tried(job, model, Truth::Shown(true), false, weight);
            }
        }
    }
}
