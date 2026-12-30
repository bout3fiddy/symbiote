use super::*;
use crate::{Base, Trace, journal, state::Search};
use serde_json::json;
use symbiote_core::standing::weight;
use symbiote_core::{Action, Feedback, HARNESS_EPOCH, Hunt, Lens, Outcome};

const REPORTED: &str = "WITH RECURSIVE below (id) AS (
        SELECT id FROM line WHERE kind = 'bug' AND added_by IN ('agent', 'idle')
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
        WHERE +line.kind IN ('files', 'bug')
    ) SELECT json_quote(id) FROM below";
const OPEN: &str = "SELECT json_array(body ->> '$.target', body ->> '$.claim.title') FROM line
    WHERE kind = 'bug' AND state <> 'done' AND body ->> '$.claim' IS NOT NULL AND id NOT IN (
        SELECT record ->> '$.run.bug' FROM run JOIN json_each(?1) ON run.id = value
        WHERE record ->> '$.run.bug' IS NOT NULL
    ) ORDER BY id DESC";

impl Repo {
    pub(crate) fn rank(&self, plan: &mut crate::Plan, need: f64) -> Result<()> {
        let policy = Guidance {
            learning: plan.advice.learning,
            starts: self.guidance(None)?.starts,
            ..Guidance::default()
        };
        assert!(need.is_finite());
        let history = self.history(&policy, need, None)?;
        (plan.standings, plan.economy) = (history.standings, history.economy);
        plan.standings.pressed(need);
        assert!(policy.learning || plan.standings.rows().next().is_none());
        Ok(())
    }

    pub(crate) fn history(
        &self,
        policy: &Guidance,
        need: f64,
        current: Option<&Base>,
    ) -> Result<History> {
        let mut history = History::default();
        if !policy.learning {
            return Ok(history);
        }
        for paths in self.seed()?.commits.into_values() {
            for path in paths {
                history.signals.entry(path).or_default().prior_fixes += 1;
            }
        }
        for (job, models) in &policy.starts {
            for (model, start) in models {
                history.standings.starts(*job, model, *start);
            }
        }
        let base = current.cloned().map_or_else(|| self.base(), Ok)?;
        let (now_ms, merged) = (crate::now_ms()?, self.merged_runs(&base.head)?);
        let db = self.store().reader()?;
        let mut traces = journal::traces(&db, journal::WINDOW_MAX)?;
        let trace_count = traces.len();
        history.proven = self.proven(&db, &traces)?;
        traces.retain(|trace| trace.run.base.branch == base.branch);
        let starts = policy.starts.get(&Action::Repair).cloned();
        let seed = traces.iter().map(|t| t.run.id + t.stages.len() as u64);
        let given = (starts.unwrap_or_default(), Some(seed.sum()), need);
        history.economy = history.proven.economy(&traces, now_ms, given);
        history.standings.priced(history.economy.books.lambda);
        history.open = db.read(OPEN, [json!(merged).to_string()])?;
        let reported: BTreeSet<_> = db.read::<u64>(REPORTED, [])?.into_iter().collect();
        if current.is_some() {
            let results = searches(&db, Some(&base.branch))?;
            history.lens = history.proven.lens(&traces, &reported, &results, now_ms);
            history.looks = results.looks(&traces, now_ms);
            history.searches = results.searches;
        }
        for trace in traces {
            let age_ms = now_ms.saturating_sub(trace.finished_ms.unwrap_or(now_ms));
            assert!(age_ms == 0 || trace.outcome.is_some());
            trace.rate(&mut history.standings, weight(age_ms), &history.proven);
            history.time(&trace);
            if let Some(outcome) = trace.outcome.filter(|_| !merged.contains(&trace.run.id)) {
                let is_open = trace
                    .run
                    .bug
                    .or(trace.run.row)
                    .is_none_or(|row| !reported.contains(&row));
                let first = trace.stages.first();
                let is_free = is_open && first.is_none_or(|stage| !stage.action.is_front());
                history.record(trace, outcome, &base, is_free);
            }
        }
        let weigh = |added_ms| weight(now_ms.saturating_sub(added_ms));
        history.proven.rate(&mut history.standings, weigh);
        assert!(trace_count as u64 <= journal::WINDOW_MAX);
        assert!(history.landed.len() + history.refuted.len() <= trace_count);
        assert!(history.covered.len() <= 2 * trace_count);
        assert!(history.refusals.len() <= trace_count);
        assert!(history.blocked.len() <= trace_count);
        Ok(history)
    }
}

impl Proven {
    fn lens(
        &self,
        traces: &[Trace],
        reported: &BTreeSet<u64>,
        results: &search::Results,
        now_ms: u64,
    ) -> Lens {
        let seed = traces.first().map_or(0, |trace| trace.run.id);
        let hunts = traces.iter().filter_map(|trace| {
            let id = trace.run.id;
            let row = trace.run.row?;
            if reported.contains(&row) || trace.harness_epoch < HARNESS_EPOCH {
                return None;
            }
            if matches!(trace.outcome?, Outcome::Interrupted | Outcome::Stale) {
                return None;
            }
            if trace.run.bug.is_some() || !trace.stages.iter().any(|s| s.action == Action::Hunt) {
                return None;
            }
            let total = results.totals.get(&id)?;
            let finds = self.finds.get(&id).into_iter().flatten();
            for (bug, done) in finds {
                if !done && !results.judged.contains(bug) {
                    return None;
                }
            }
            let age = now_ms.saturating_sub(trace.finished_ms?);
            Some(Hunt {
                lens: trace.lens?,
                run: id,
                nano_usd: total.cost,
                serious: total.serious,
                weight: weight(age),
            })
        });
        assert!(results.judged.len() as u64 <= journal::WINDOW_MAX);
        Lens::choose(seed, hunts)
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
            && trace.is_settled()
            && let Some(key) = &trace.fingerprint
        {
            let most_recent = self.blocked.entry(key.clone()).or_insert(trace.run.id);
            assert!(*most_recent >= trace.run.id);
        }
        let refused = |d: &crate::acceptance::Receipt| d.outcome == Outcome::Rejected;
        if trace.delivery.as_ref().is_some_and(refused) {
            self.refusals.extend(trace.objections(0).last().cloned());
        }
        let signal = self.signals.entry(trace.run.target.clone()).or_default();
        let broke_main = crate::acceptance::Receipt::broke_main;
        let post_merge_failed = trace.delivery.as_ref().is_some_and(broke_main);
        let suspect = crate::acceptance::Receipt::is_suspect;
        let is_suspect = trace.delivery.as_ref().is_some_and(suspect);
        if post_merge_failed && trace.feedback.is_none() {
            signal.record(trace.run.base == *base, Outcome::Rejected, None);
        } else if !is_suspect || trace.feedback.is_some() {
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

impl search::Results {
    fn looks(
        &self,
        traces: &[Trace],
        now_ms: u64,
    ) -> Vec<(String, Option<symbiote_core::Severity>, f64)> {
        let grades: BTreeMap<_, _> = traces
            .iter()
            .filter_map(|run| Some((run.run.id, run.confirmed()?.1)))
            .collect();
        let looks: Vec<_> = traces
            .iter()
            .filter(|run| matches!(run.run.search, Some(Search::Map)))
            .filter_map(|run| {
                let hunt = run
                    .stages
                    .iter()
                    .find(|s| s.action == Action::Hunt && s.is_done())?;
                if matches!(run.outcome, Some(Outcome::Interrupted | Outcome::Stale)) {
                    return None;
                }
                let when = now_ms.saturating_sub(hunt.started_ms);
                let judges = &self.totals.get(&run.run.id)?.judges;
                let confirmed = judges.iter().filter_map(|id| grades.get(id)).copied().max();
                Some((hunt.meter.model.clone()?, confirmed, weight(when)))
            })
            .collect();
        assert!(looks.len() <= traces.len());
        assert!(looks.iter().all(|(_, _, weight)| *weight <= 1.0));
        looks
    }
}
