use super::*;
use crate::{Base, Trace};
use serde_json::json;
use symbiote_core::standing::weight;
use symbiote_core::{Action, Feedback, Outcome};

const OPEN: &str = "SELECT json_array(body ->> '$.target', body ->> '$.claim.title') FROM line
    WHERE kind = 'bug' AND state <> 'done' AND body ->> '$.claim' IS NOT NULL AND id NOT IN (
        SELECT record ->> '$.run.bug' FROM run JOIN json_each(?1) ON run.id = value
        WHERE record ->> '$.run.bug' IS NOT NULL
    ) ORDER BY id DESC";

impl Repo {
    pub(crate) fn rank(&self, plan: &mut crate::Plan) -> Result<()> {
        let policy = Guidance {
            learning: plan.advice.learning,
            starts: self.guidance(None)?.starts,
            ..Guidance::default()
        };
        let history = self.history(&policy)?;
        (plan.standings, plan.economy) = (history.standings, history.economy);
        assert!(policy.learning || plan.standings.rows().next().is_none());
        Ok(())
    }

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
        for (job, models) in &policy.starts {
            for (model, start) in models {
                history.standings.starts(*job, model, *start);
            }
        }
        let seed_count = history.groups.len();
        assert!(seed_count <= FIXES_MAX);
        let (base, now_ms) = (self.base()?, crate::now_ms()?);
        let merged = self.merged_runs(&base.head)?;
        let mut traces = self.traces(TRAINING_RUNS)?;
        let trace_count = traces.len();
        history.proven = self.proven(&traces)?;
        traces.retain(|trace| trace.run.base.branch == base.branch);
        let starts = policy.starts.get(&Action::Repair).cloned();
        let seed = traces
            .iter()
            .map(|trace| trace.run.id + trace.stages.len() as u64);
        let given = (starts.unwrap_or_default(), Some(seed.sum()));
        history.economy = history.proven.economy(&traces, now_ms, given)?;
        let sure = history
            .proven
            .economy(&traces, now_ms, Default::default())?;
        history.standings.priced(sure.books.lambda);
        history.open = self.read(OPEN, [json!(merged).to_string()])?;
        let sql = "WITH RECURSIVE below (id) AS (
                SELECT id FROM line WHERE kind = 'bug' AND added_by IN ('agent', 'idle')
                UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
                WHERE line.kind IN ('files', 'bug')
            ) SELECT json_quote(id) FROM below";
        let reported: BTreeSet<_> = self.read::<u64>(sql, [])?.into_iter().collect();
        for trace in traces {
            let age_ms = now_ms.saturating_sub(trace.finished_ms.unwrap_or(now_ms));
            assert!(age_ms == 0 || trace.outcome.is_some());
            trace.rate(&mut history.standings, weight(age_ms), &history.proven);
            history.time(&trace);
            if let Some(outcome) = trace.outcome {
                let is_open = trace
                    .run
                    .bug
                    .or(trace.run.row)
                    .is_none_or(|row| !reported.contains(&row));
                let first = trace.stages.first();
                let is_free = is_open && first.is_none_or(|stage| !stage.action.is_front());
                if !merged.contains(&trace.run.id) {
                    history.record(trace, outcome, &base, is_free);
                }
            }
        }
        let weigh = |added_ms| weight(now_ms.saturating_sub(added_ms));
        history.proven.rate(&mut history.standings, weigh);
        assert!(trace_count as u64 <= TRAINING_RUNS);
        assert!(history.landed.len() + history.refuted.len() <= trace_count);
        assert!(history.covered.len() <= 2 * trace_count);
        assert!(history.refusals.len() <= trace_count);
        assert!(history.blocked.len() <= trace_count);
        assert_eq!(history.groups.len(), seed_count + history.landed.len());
        Ok(history)
    }
}

impl History {
    fn time(&mut self, trace: &Trace) {
        let known = self.quick.len();
        let stages = trace.stages.iter().chain(&trace.prior_attempts);
        for stage in stages {
            let is_refused = stage.result == "checks_failed";
            for check in &stage.meter.checks {
                let Some(test) = &check.test else { continue };
                assert!(!test.is_empty());
                let quick = self.quick.entry(test.clone()).or_default();
                quick.ms = quick.ms.saturating_add(check.duration_ms);
                quick.caught += u64::from(is_refused && check.code != 0);
            }
        }
        assert!(self.quick.len() >= known);
    }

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
            assert!(heard.len() <= SILENCES_MAX);
        }
    }

    pub(super) fn is_silent(&self, run: u64) -> bool {
        assert!(run > 0);
        let heard = self.heard.get(&run);
        assert!(heard.is_none_or(|heard| heard.len() <= SILENCES_MAX));
        heard.is_some_and(|heard| *heard == [false; SILENCES_MAX])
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
        let is_false = trace.feedback == Some(Feedback::FalsePositive);
        let note = trace.delivery.as_ref().and_then(|d| d.note.clone());
        let note = note.or_else(|| trace.last_word().filter(|_| is_false).cloned());
        if (outcome == Outcome::Refuted
            || outcome == Outcome::Declined && note.is_some()
            || is_false)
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
