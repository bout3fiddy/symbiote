use super::*;
use symbiote_core::{BanditRun, BanditTarget};

const FULL_WEIGHT_BYTES: f64 = 5_000.0;
const FRESH_LINES_MAX: u32 = 300;
const SWEEP_EVERY: u64 = 4;

type Pick = (usize, Lens, Option<String>);

impl Planning<'_> {
    pub(super) fn select(&self, targets: &mut [&File]) -> Result<Selection> {
        let runtime = self.request.runtime;
        let current = format!("{}:{runtime:?}", self.inventory.base.head);
        let Changes {
            changed,
            changed_break,
            ..
        } = &self.changes;
        assert!(!targets.is_empty());
        let interrupted = self.interrupted();
        let changes: Vec<_> = targets
            .iter()
            .filter(|f| changed.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        let changes_break: Vec<_> = targets
            .iter()
            .filter(|f| changed_break.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        targets.sort_by_cached_key(|file| {
            let advice = self.advice(&file.path);
            (
                !interrupted.contains(file.path.as_str()),
                !advice.changed,
                std::cmp::Reverse(advice.priority),
                advice.signal.visits,
                !file.path.starts_with("src/"),
            )
        });
        let (cursor, lens, hunter_model) = self.pick(targets, &current, &interrupted)?;
        assert!(cursor < targets.len());
        assert!(changes.len() <= changed.len());
        assert!(changes_break.len() <= changed_break.len());
        Ok(Selection {
            cursor,
            lens,
            hunter_model,
            changes,
            changes_break,
        })
    }

    fn pick(&self, targets: &[&File], current: &str, interrupted: &BTreeSet<&str>) -> Result<Pick> {
        let Request {
            position,
            previous,
            pool,
            now_ms,
            forced,
            ..
        } = self.request;
        assert!(!targets.is_empty());
        assert!(!interrupted.contains(""));
        let runs = self.runs();
        let ranked = |path: &str, lens| symbiote_core::pick_model(path, lens, &runs, pool, now_ms);
        let place = |path: &str| targets.iter().position(|file| file.path == path);
        if let Some((path, lens, model)) = forced {
            let at = place(path).context("target not eligible at revision")?;
            let is_changed = self.changes.changed.contains(path);
            let usual = [Lens::Break, Lens::Guards][usize::from(is_changed)];
            let lens = lens.unwrap_or(usual);
            let model = model.map(str::to_owned).or_else(|| ranked(path, lens));
            return Ok((at, lens, model));
        }
        if !self.inventory.guidance.learning {
            let is_known = current == previous;
            let at = if is_known {
                position % targets.len()
            } else {
                0
            };
            return Ok((at, Lens::Break, ranked(&targets[at].path, Lens::Break)));
        }
        let open = self.targets(targets, interrupted)?;
        let choice = symbiote_core::pick_ucb(&open, &runs, pool, now_ms);
        let choice = choice.context("nothing to hunt")?;
        let at = place(&choice.target).context("missing target")?;
        let model = (!choice.model.is_empty()).then_some(choice.model);
        Ok((at, choice.lens, model))
    }

    fn churn(&self) -> BTreeMap<String, (u32, u32)> {
        let head = &self.inventory.base.head;
        let mut recent = BTreeMap::<String, (u32, u32)>::new();
        let log = [
            "log",
            "--no-merges",
            "--no-renames",
            "-n",
            "64",
            "--format=%H",
            "--numstat",
            head,
        ];
        let mut is_ours = false;
        let text = self.repo.git(&log).unwrap_or_default();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let mut fields = line.splitn(3, '\t');
            let mut count = || fields.next().and_then(|n| n.parse().ok()).unwrap_or(0_u32);
            let lines = count().saturating_add(count());
            let Some(path) = fields.next() else {
                is_ours = self.history.our_commits.contains(line);
                continue;
            };
            if !is_ours {
                let (commits, changed) = recent.entry(path.to_owned()).or_default();
                *commits += 1;
                *changed = changed.saturating_add(lines);
            }
        }
        assert!(recent.values().all(|(commits, _)| *commits > 0));
        assert!(!recent.contains_key(""));
        recent
    }

    fn cochanges(&self) -> BTreeMap<&str, u32> {
        let history = &self.history;
        let mut cochange_buggy = std::collections::BTreeMap::<&str, u32>::new();
        for group in &history.groups {
            let buggy = group.iter().any(|p| {
                history
                    .signals
                    .get(p)
                    .is_some_and(|s| s.prior_fixes > 0 || s.landed > 0 || s.regressions > 0)
            });
            if buggy {
                for p in group {
                    *cochange_buggy.entry(p.as_str()).or_default() += 1;
                }
            }
        }
        assert!(cochange_buggy.values().all(|count| *count > 0));
        cochange_buggy
    }

    fn runs(&self) -> Vec<BanditRun> {
        let state = &self.state;
        let history = &self.history;
        let mut bandit_runs = history.runs.clone();
        for job in &state.jobs {
            bandit_runs.push(symbiote_core::BanditRun {
                target: job.ticket.target.clone(),
                lens: job.lens.unwrap_or(symbiote_core::Lens::Break),
                model: job.model.clone().unwrap_or_default(),
                confirmed: false,
                is_open: false,
                ended_ms: None,
                in_flight: true,
                epoch: symbiote_core::HARNESS_EPOCH,
                missed: false,
            });
        }
        let active = &bandit_runs[history.runs.len()..];
        assert!(active.iter().all(|r| r.in_flight && !r.confirmed));
        assert!(active.iter().all(|r| r.ended_ms.is_none()));
        assert!(bandit_runs.len() >= history.runs.len());
        assert!(bandit_runs.len() <= history.runs.len() + state.jobs.len());
        bandit_runs
    }

    fn targets(
        &self,
        targets: &[&File],
        interrupted: &BTreeSet<&str>,
    ) -> Result<Vec<BanditTarget>> {
        let state = &self.state;
        let guidance = &self.inventory.guidance;
        let Changes {
            changed,
            changed_break,
            ..
        } = &self.changes;
        let sweep = (state.sequence + 1).is_multiple_of(SWEEP_EVERY);
        let candidate = |f: &File, weight| BanditTarget {
            target: f.path.clone(),
            weight,
            changed: !sweep && changed.contains(f.path.as_str()),
            changed_break: !sweep && changed_break.contains(f.path.as_str()),
            interrupted: !sweep && interrupted.contains(f.path.as_str()),
        };
        let recent_churn = self.churn();
        let cochange_buggy = self.cochanges();
        let mut active_targets = self.repo.held_files(state)?;
        active_targets.extend(state.busy_files().cloned());
        let mut bandit_targets: Vec<BanditTarget> = targets
            .iter()
            .filter(|f| !active_targets.contains(f.path.as_str()))
            .map(|f| {
                let adv = self.advice(&f.path);
                let (commits, lines) = recent_churn.get(&f.path).copied().unwrap_or_default();
                let churn_boost = f64::from(commits.min(6)) * 0.15;
                let fresh_lines = if sweep { 0 } else { lines.min(FRESH_LINES_MAX) };
                let fresh = 1.0 + f64::from(fresh_lines) / 100.0;
                let cochange_boost = f64::from(
                    cochange_buggy
                        .get(f.path.as_str())
                        .copied()
                        .unwrap_or(0)
                        .min(4),
                ) * 0.25;
                let size = (f.bytes as f64 / FULL_WEIGHT_BYTES).clamp(0.25, 1.0);
                let interest = guidance.area_weight(&f.path)
                    + churn_boost
                    + cochange_boost
                    + f64::from(adv.signal.prior_fixes.min(8)) * 0.25
                    + f64::from(adv.signal.regressions.min(4)) * 6.0
                    + f64::from(adv.signal.useful.min(4)) * 0.5
                    - f64::from(adv.signal.false_positives.min(4)) * 0.5;
                let weight = (interest * size * fresh).max(0.25);
                assert!(weight.is_finite());
                assert!(weight >= 0.25);
                candidate(f, weight)
            })
            .collect();
        if bandit_targets.is_empty() {
            bandit_targets = targets
                .iter()
                .map(|f| candidate(f, guidance.area_weight(&f.path)))
                .collect();
        }
        assert!(!bandit_targets.is_empty());
        assert!(bandit_targets.len() <= targets.len());
        Ok(bandit_targets)
    }
}

impl Planning<'_> {
    fn interrupted(&self) -> BTreeSet<&str> {
        let state = &self.state;
        let base = &self.inventory.base;
        assert!(state.recent.len() <= crate::state::HISTORY_MAX);
        state
            .recent
            .iter()
            .filter(|r| {
                r.outcome == symbiote_core::Outcome::Interrupted
                    && r.ticket.bug.is_none()
                    && r.ticket.base == *base
                    && (state.changes.contains(&r.ticket.target)
                        || state.changes_break.contains(&r.ticket.target))
            })
            .map(|r| r.ticket.target.as_str())
            .collect::<BTreeSet<_>>()
    }
}
