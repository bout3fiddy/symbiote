use super::*;
use crate::{Base, Trace};
use symbiote_core::standing::{Truth, weight};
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
        let (base, now_ms) = (self.base()?, crate::now_ms()?);
        let traces = self.traces(TRAINING_RUNS)?;
        let trace_count = traces.len();
        history.proven = self.proven(&traces)?;
        assert!(
            traces
                .windows(2)
                .all(|pair| pair[0].run.id > pair[1].run.id)
        );
        let sql = "SELECT json_quote(id) FROM line WHERE kind = 'bug' AND added_by = 'agent'";
        let reported: BTreeSet<_> = self.read::<u64>(sql, [])?.into_iter().collect();
        for trace in traces {
            if trace.run.base.branch == base.branch
                && let Some(outcome) = trace.outcome
            {
                let is_open = trace.run.bug.is_none_or(|bug| !reported.contains(&bug));
                let first = trace.stages.first();
                let is_free = is_open && first.is_none_or(|stage| !stage.action.is_front());
                let age_ms = now_ms.saturating_sub(trace.finished_ms.unwrap_or(now_ms));
                trace.rate(&mut history.standings, weight(age_ms), &history.proven);
                history.record(trace, outcome, &base, is_free);
            }
        }
        let weigh = |added_ms| weight(now_ms.saturating_sub(added_ms));
        history.proven.rate(&mut history.standings, weigh);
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
        let broke_main = crate::acceptance::Receipt::broke_main;
        let post_merge_failed = trace.delivery.as_ref().is_some_and(broke_main);
        if post_merge_failed && trace.feedback.is_none() {
            signal.record(trace.run.base == *base, Outcome::Rejected, None);
        } else {
            signal.record(trace.run.base == *base, outcome, trace.feedback);
        }
        self.listen(&trace);
        if is_free {
            self.hunt(&trace, outcome);
        }
        if !post_merge_failed || trace.feedback.is_some() {
            self.notes(trace, outcome, is_free)
        }
    }

    fn listen(&mut self, trace: &Trace) {
        let stages = trace.prior_attempts.iter().chain(&trace.stages).rev();
        let replays = stages.filter(|stage| stage.action == Action::Baseline);
        for (run, label) in replays.flat_map(|stage| &stage.meter.guards) {
            let heard = self.heard.entry(*run).or_default();
            heard.push(label != "invalid");
            heard.truncate(SILENCES_MAX);
            assert!(!heard.is_empty());
        }
    }

    pub(super) fn is_silent(&self, run: u64) -> bool {
        assert!(run > 0);
        let heard = self.heard.get(&run);
        assert!(heard.is_none_or(|heard| heard.len() <= SILENCES_MAX));
        heard.is_some_and(|heard| *heard == [false; SILENCES_MAX])
    }

    fn hunt(&mut self, trace: &Trace, outcome: Outcome) {
        assert!(trace.finished_ms.is_some());
        let Some((model, truth)) = trace.hunted(&self.proven) else {
            return;
        };
        let confirmed = truth == Truth::Shown(true);
        let has_failed = outcome == Outcome::Interrupted && !confirmed;
        assert!(!confirmed || !has_failed);
        let lens = trace.lens.unwrap_or(symbiote_core::Lens::Break);
        let cell = |r: &&symbiote_core::BanditRun| r.target == trace.run.target && r.lens == lens;
        let misses = self.runs.iter().filter(cell).filter(|r| r.missed).count();
        assert!(misses == 0 || symbiote_core::is_free_miss(misses - 1));
        let run = symbiote_core::BanditRun {
            target: trace.run.target.clone(),
            lens,
            model: model.clone(),
            confirmed,
            is_open: truth == Truth::Open,
            ended_ms: trace.finished_ms,
            in_flight: false,
            epoch: trace.harness_epoch,
            missed: has_failed && symbiote_core::is_free_miss(misses),
        };
        let also = trace.also.iter().map(|also| symbiote_core::BanditRun {
            lens: also.lens,
            confirmed: false,
            is_open: also.found,
            missed: false,
            ..run.clone()
        });
        assert!(also.clone().all(|other| other.lens != lens));
        self.runs.extend(also);
        self.runs.push(run);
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
