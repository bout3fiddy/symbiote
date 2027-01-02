use super::*;
use crate::{Base, Trace, journal, state::Search};
use symbiote_core::{Action, Feedback, HARNESS_EPOCH, Hunt, Lens, Outcome, Severity};
use symbiote_core::{economy::Economy, standing::weight};

const REPORTED: &str = "WITH RECURSIVE below (id) AS (
        SELECT id FROM line WHERE kind = 'bug' AND added_by IN ('agent', 'idle')
        UNION SELECT line.id FROM below JOIN line ON line.parent = below.id
        WHERE +line.kind IN ('files', 'bug')
    ) SELECT json_quote(id) FROM below";
const OPEN: &str =
    "WITH OPENED SELECT json_array(body ->> '$.target', body ->> '$.claim.title') FROM line
    WHERE kind = 'bug' AND state <> 'done' AND body ->> '$.claim' IS NOT NULL AND id NOT IN (
        SELECT record ->> '$.run.bug' FROM run WHERE record ->> '$.run.bug' IS NOT NULL
        AND id IN (SELECT value FROM json_each('VISIBLE')
            UNION SELECT own FROM carried WHERE lead IN (SELECT value FROM json_each('VISIBLE')))
    ) ORDER BY id DESC";

#[derive(Default)]
pub(crate) struct Ask {
    pub(crate) need: f64,
    pub(crate) harm: Severity,
    pub(crate) own_runs: BTreeSet<u64>,
    pub(crate) own_bugs: BTreeSet<u64>,
}

impl Ask {
    fn skips(&self, trace: &Trace) -> bool {
        assert!(trace.run.id > 0);
        let matches = self.own_runs.contains(&trace.run.id)
            || trace
                .run
                .bug
                .is_some_and(|bug| self.own_bugs.contains(&bug));
        assert!(!matches || !self.own_runs.is_empty() || !self.own_bugs.is_empty());
        trace.finished_ms.is_none() && matches
    }
}

impl Repo {
    pub(crate) fn rank(
        &self,
        plan: &mut crate::Plan,
        need: f64,
        harm: Severity,
        (lead, members): (&Trace, &[Trace]),
    ) -> Result<()> {
        let policy = Guidance {
            learning: plan.advice.learning,
            starts: self.guidance(None)?.starts,
            ..Guidance::default()
        };
        assert!(need.is_finite());
        let all = std::iter::once(lead).chain(members);
        let own_runs = all.clone().map(|trace| trace.run.id).collect();
        let own_bugs = all.filter_map(|trace| trace.run.bug).collect();
        let ask = Ask {
            need,
            harm,
            own_runs,
            own_bugs,
        };
        let history = self.history(&policy, ask, None)?;
        (plan.standings, plan.economy) = (history.standings, history.economy);
        plan.standings.pressed(need);
        assert!(policy.learning || plan.standings.rows().next().is_none());
        Ok(())
    }

    pub(crate) fn history(
        &self,
        policy: &Guidance,
        ask: Ask,
        current: Option<&Base>,
    ) -> Result<History> {
        let mut history = History::default();
        if !policy.learning {
            return Ok(history);
        }
        history.start(self.seed()?, policy);
        let base = current.cloned().map_or_else(|| self.base(), Ok)?;
        let now_ms = crate::now_ms()?;
        let window = self.window(&base.head, journal::WINDOW_MAX)?;
        let db = &window.db;
        let merged = db.merged.seen.clone();
        let trace_count = window.heads.len();
        history.proven = self.proven(&window)?;
        history.open = db.read(&db.merged.holding(OPEN), [])?;
        let reported: BTreeSet<_> = db.read::<u64>(REPORTED, [])?.into_iter().collect();
        let rows = current
            .map(|base| search::rows(db, Some(&base.branch), search::UNPAID))
            .transpose()?;
        let mut survey = Survey::default();
        let mut episodes = Episodes::default();
        let mut seed = 0;
        window.visit(|trace| {
            if trace.run.base.branch != base.branch {
                return;
            }
            seed += trace.run.id + trace.stages.len() as u64;
            episodes.record(&trace, &history.proven, now_ms, ask.need, ask.skips(&trace));
            if rows.is_some() {
                let hunt = trace.unpaid_hunt(&reported, now_ms);
                survey.record(&trace, hunt, now_ms);
            }
            let age_ms = now_ms.saturating_sub(trace.finished_ms.unwrap_or(now_ms));
            assert!(age_ms == 0 || trace.outcome.is_some());
            trace.rate(&mut history.standings, weight(age_ms), &history.proven);
            history.time(&trace);
            if let Some(outcome) = trace.outcome.filter(|_| !merged.contains(&trace.run.id)) {
                let row = trace.run.bug.or(trace.run.row);
                let is_open = row.is_none_or(|row| !reported.contains(&row));
                let first = trace.stages.first();
                let is_free = is_open && first.is_none_or(|stage| !stage.action.is_front());
                history.record(trace, outcome, &base, is_free);
            }
        })?;
        if let Some(rows) = rows {
            survey.finish(&mut history, rows)?;
        }
        let empty = BTreeMap::new();
        let starts = policy.starts.get(&Action::Repair).unwrap_or(&empty);
        let rate = episodes.points_per_usd();
        history.economy = Economy::new(episodes.runs, starts, Some(seed), ask.harm);
        history.standings.priced(rate, ask.harm);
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

impl Trace {
    fn unpaid_hunt(&self, reported: &BTreeSet<u64>, now_ms: u64) -> Option<Hunt> {
        assert!(self.run.id > 0);
        assert!(now_ms > 0);
        let row = self.run.row?;
        if reported.contains(&row) || self.harness_epoch < HARNESS_EPOCH {
            return None;
        }
        if matches!(self.outcome?, Outcome::Interrupted | Outcome::Stale) {
            return None;
        }
        if self.run.bug.is_some() || !self.stages.iter().any(|s| s.action == Action::Hunt) {
            return None;
        }
        let age = now_ms.saturating_sub(self.finished_ms?);
        Some(Hunt {
            lens: self.lens?,
            run: self.run.id,
            nano_usd: 0,
            serious: 0,
            weight: weight(age),
        })
    }
}

impl Proven {
    fn hunt(&self, hunt: Hunt, results: &search::Results) -> Option<Hunt> {
        assert!(hunt.nano_usd == 0 && hunt.serious == 0);
        assert!(results.judged.len() as u64 <= journal::WINDOW_MAX);
        let total = results.totals.get(&hunt.run)?;
        let mut finds = self.finds.get(&hunt.run).into_iter().flatten();
        let is_settled = finds.all(|(bug, done)| *done || results.judged.contains(bug));
        is_settled.then_some(Hunt {
            nano_usd: total.cost,
            serious: total.serious,
            ..hunt
        })
    }
}

impl History {
    fn start(&mut self, seed: Seed, policy: &Guidance) {
        assert!(policy.learning);
        assert!(self.signals.is_empty());
        for paths in seed.commits.into_values() {
            for path in paths {
                self.signals.entry(path).or_default().prior_fixes += 1;
            }
        }
        for (job, models) in &policy.starts {
            for (model, start) in models {
                self.standings.starts(*job, model, *start);
            }
        }
    }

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
            let mut landed = trace;
            landed.prior_attempts = vec![];
            landed.stages.retain(|stage| stage.action == Action::Review);
            for stage in &mut landed.stages {
                stage.meter.calls = vec![];
            }
            self.landed.push(landed);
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

#[derive(Default)]
struct Survey {
    seed: u64,
    hunts: Vec<Hunt>,
    grades: BTreeMap<u64, symbiote_core::Severity>,
    maps: Vec<(u64, String, f64)>,
    paid: Vec<(u64, search::Paid)>,
}

impl Survey {
    fn record(&mut self, run: &Trace, hunt: Option<Hunt>, now_ms: u64) {
        let id = run.run.id;
        if self.seed == 0 {
            self.seed = id;
        }
        assert!(id > 0);
        assert!(id <= self.seed);
        self.paid.push((id, search::Paid::of(run)));
        self.hunts.extend(hunt);
        if let Some((_, grade)) = run.confirmed() {
            self.grades.insert(id, grade);
        }
        if matches!(run.run.search, Some(Search::Map))
            && !matches!(run.outcome, Some(Outcome::Interrupted | Outcome::Stale))
            && let Some(stage) = run
                .stages
                .iter()
                .find(|s| s.action == Action::Hunt && s.is_done())
            && let Some(model) = &stage.meter.model
        {
            let when = now_ms.saturating_sub(stage.started_ms);
            self.maps.push((id, model.clone(), weight(when)));
        }
    }

    fn finish(self, history: &mut History, rows: Vec<search::ResultRow>) -> Result<()> {
        let count = self.maps.len();
        let results = search::settle(rows, self.paid, &history.proven.returned)?;
        history.looks = self
            .maps
            .into_iter()
            .filter_map(|(id, model, weight)| {
                let total = results.totals.get(&id)?;
                let grade = total
                    .judges
                    .iter()
                    .filter_map(|id| self.grades.get(id))
                    .copied()
                    .max();
                Some((model, grade, total.cost, weight))
            })
            .collect();
        let hunts = self.hunts.into_iter();
        let hunts = hunts.filter_map(|hunt| history.proven.hunt(hunt, &results));
        history.lens = Lens::choose(self.seed, hunts);
        history.searches = results.searches;
        assert!(history.looks.len() <= count);
        assert!(history.looks.iter().all(|(_, _, _, weight)| *weight <= 1.0));
        Ok(())
    }
}
