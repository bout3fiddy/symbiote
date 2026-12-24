use super::*;
use crate::{Base, Trace};
use symbiote_core::{Action, Feedback, Outcome};

impl Repo {
    pub(crate) fn history(&self, policy: &Guidance) -> Result<History> {
        let mut history = History::default();
        if !policy.learning {
            return Ok(history);
        }
        for paths in self.seed()?.commits.into_values() {
            for p in &paths {
                history.signals.entry(p.clone()).or_default().prior_fixes += 1;
            }
            history.groups.push(paths);
        }
        let seed_count = history.groups.len();
        assert!(seed_count <= FIXES_MAX);
        let base = self.base()?;
        let traces = self.traces(TRAINING_RUNS)?;
        let trace_count = traces.len();
        assert!(
            traces
                .windows(2)
                .all(|pair| pair[0].run.id > pair[1].run.id)
        );
        let sql = "SELECT json_group_array(id) FROM bug WHERE words IS NOT NULL";
        let reported = self.read::<BTreeSet<u64>>(sql, [])?.pop();
        let reported = reported.unwrap_or_default();
        for trace in traces {
            if trace.run.base.branch == base.branch
                && let Some(outcome) = trace.outcome
            {
                let is_free = trace.run.bug.is_none_or(|bug| !reported.contains(&bug));
                history.record(trace, outcome, &base, is_free);
            }
        }
        assert!(trace_count as u64 <= TRAINING_RUNS);
        assert!(history.runs.len() <= 2 * trace_count);
        assert!(history.landed.len() + history.open.len() + history.refuted.len() <= trace_count);
        assert!(history.covered.len() <= 2 * trace_count);
        assert!(history.refusals.len() <= trace_count);
        assert!(history.blocked.len() <= trace_count);
        assert_eq!(history.groups.len(), seed_count + history.landed.len());
        assert!(history.our_commits.len() <= 2 * history.landed.len());
        Ok(history)
    }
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

impl History {
    fn record(&mut self, trace: Trace, outcome: Outcome, base: &Base, is_free: bool) {
        assert_eq!(trace.run.base.branch, base.branch);
        assert_eq!(trace.outcome, Some(outcome));
        if trace.run.base == *base
            && (trace.feedback == Some(Feedback::FalsePositive)
                || matches!(outcome, Outcome::Ready | Outcome::Declined))
            && let Some(key) = &trace.fingerprint
        {
            let most_recent = self.blocked.entry(key.clone()).or_insert(trace.run.id);
            assert!(*most_recent >= trace.run.id);
        }
        let refused = |d: &crate::acceptance::Receipt| d.outcome == Outcome::Rejected;
        if trace.delivery.as_ref().is_some_and(refused) {
            self.refusals.extend(trace.objections().last().cloned());
        }
        let signal = self.signals.entry(trace.run.target.clone()).or_default();
        let post_merge_failed = trace
            .delivery
            .as_ref()
            .is_some_and(|d| d.gate == symbiote_core::accept::Gate::Failed && d.merged.is_some());
        if post_merge_failed && trace.feedback.is_none() {
            signal.record(trace.run.base == *base, Outcome::Rejected, None);
        } else {
            signal.record(trace.run.base == *base, outcome, trace.feedback);
        }
        if is_free {
            self.hunt(&trace, outcome);
        }
        if !post_merge_failed || trace.feedback.is_some() {
            self.notes(trace, outcome, is_free)
        }
    }

    fn hunt(&mut self, trace: &Trace, outcome: Outcome) {
        let mut stages = trace.stages.iter();
        let first = stages.find(|s| matches!(s.action, Action::Hunt | Action::Prove));
        let hunt_stage = first.filter(|s| s.action == Action::Hunt);
        let self_failed = outcome == Outcome::Interrupted && model_self_failure(trace);
        if let Some(hunt) = hunt_stage
            && let Some(model) = &hunt.meter.model
            && (!matches!(
                outcome,
                Outcome::Interrupted | Outcome::BaselineFailed | Outcome::Stale
            ) || self_failed)
        {
            let confirmed = !self_failed
                && trace
                    .stages
                    .iter()
                    .any(|s| s.action == Action::Judge && s.result == "approved")
                && trace.feedback != Some(Feedback::FalsePositive)
                && outcome != Outcome::Declined;
            assert!(!confirmed || !self_failed);
            assert!(!confirmed || trace.feedback != Some(Feedback::FalsePositive));
            assert!(!confirmed || outcome != Outcome::Declined);
            assert!(trace.finished_ms.is_some());
            let lens = trace.lens.unwrap_or(symbiote_core::Lens::Break);
            let cell =
                |r: &&symbiote_core::BanditRun| r.target == trace.run.target && r.lens == lens;
            let misses = self.runs.iter().filter(cell).filter(|r| r.missed).count();
            assert!(misses <= FREE_MISSES_MAX);
            let run = symbiote_core::BanditRun {
                target: trace.run.target.clone(),
                lens,
                model: model.clone(),
                confirmed,
                ended_ms: trace.finished_ms,
                in_flight: false,
                epoch: trace.harness_epoch,
                missed: self_failed && misses < FREE_MISSES_MAX,
            };
            let also = trace.also.iter().map(|also| symbiote_core::BanditRun {
                lens: also.lens,
                confirmed: also.found,
                missed: false,
                ..run.clone()
            });
            assert!(also.clone().all(|other| other.lens != lens));
            self.runs.extend(also);
            self.runs.push(run);
        }
    }

    fn notes(&mut self, trace: Trace, outcome: Outcome, is_free: bool) {
        assert_eq!(trace.outcome, Some(outcome));
        assert!(self.landed.len() <= self.groups.len());
        let notes = trace
            .notes()
            .filter(|(_, note)| is_free && !note.trim().is_empty());
        let target = &trace.run.target;
        self.covered
            .extend(notes.map(|(lens, note)| (target.clone(), lens, note.clone())));
        if matches!(
            outcome,
            Outcome::Ready
                | Outcome::NoRepair
                | Outcome::Regression
                | Outcome::Rejected
                | Outcome::Stale
        ) && trace.feedback != Some(Feedback::FalsePositive)
            && let Some(title) = &trace.title
        {
            self.open.push((trace.run.target.clone(), title.clone()));
        }
        let note = trace.delivery.as_ref().and_then(|d| d.note.clone());
        if (outcome == Outcome::Refuted || outcome == Outcome::Declined && note.is_some())
            && let Some(title) = &trace.title
        {
            let judge = trace
                .stages
                .iter()
                .rfind(|s| matches!(s.action, Action::Judge | Action::Review));
            let reason = note.or_else(|| {
                judge.and_then(|s| s.meter.summary.clone().or_else(|| s.meter.reason.clone()))
            });
            self.refuted.push((
                trace.run.target.clone(),
                RefutedNote {
                    title: title.clone(),
                    reason,
                },
            ));
        }
        if outcome == Outcome::Landed && trace.feedback != Some(Feedback::FalsePositive) {
            if let Some(sha) = trace.delivery.as_ref().and_then(|d| d.merged.as_ref()) {
                self.our_commits.insert(sha.clone());
            }
            if let Some(p) = &trace.run.proposal {
                self.our_commits.insert(p.commit.clone());
            }
            self.groups.push(trace.changed.clone());
            self.landed.push(trace);
        }
    }

    pub(super) fn open_findings(&self, primary: &str, advice: &mut Advice) {
        let same_area =
            |p: &str| p == primary || Path::new(p).parent() == Path::new(primary).parent();
        assert!(advice.open_findings.is_empty());
        let open = self.open.iter();
        let mut open_pairs: Vec<_> = open
            .map(|(t, title)| (t.as_str(), title.as_str()))
            .collect();
        open_pairs.sort_by_key(|(t, _)| !same_area(t));
        for (target, title) in open_pairs {
            let entry = if target == primary {
                title.to_owned()
            } else {
                format!("{title} ({target})")
            };
            if !advice.fixed_here.iter().any(|f| f == title)
                && !advice.open_findings.contains(&entry)
            {
                advice.open_findings.push(entry);
                if advice.open_findings.len() == OPEN_FINDINGS_MAX {
                    break;
                }
            }
        }
        assert!(advice.open_findings.len() <= OPEN_FINDINGS_MAX);
        assert!(advice.open_findings.len() <= self.open.len());
    }
}
