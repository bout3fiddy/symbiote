use super::*;
use symbiote_core::{BanditRun, BanditTarget};

const FULL_WEIGHT_BYTES: f64 = 5_000.0;
const FRESH_LINES_MAX: u32 = 300;

type Pick = (usize, Lens, Option<String>);

impl Planning<'_> {
    pub(super) fn select(&self, targets: &mut [&File]) -> Result<Selection> {
        let Inventory {
            files,
            guidance,
            base,
            ..
        } = self.inventory;
        let runtime = self.request.runtime;
        let current = format!("{}:{runtime:?}", base.head);
        let state = &self.state;
        let Changes {
            changed,
            changed_break,
            ..
        } = &self.changes;
        let index: std::collections::BTreeMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(i, f)| (&f.path, i))
            .collect();

        assert!(!targets.is_empty());
        let interrupted = self.interrupted();
        let changes = targets
            .iter()
            .filter(|f| changed.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        let changes_break = targets
            .iter()
            .filter(|f| changed_break.contains(f.path.as_str()))
            .map(|f| f.path.clone())
            .collect();
        let reset_visits = state.revision != current
            || targets
                .iter()
                .all(|f| state.visited.contains(&index[&f.path]));
        targets.sort_by_cached_key(|file| {
            let advice = self.advice(&file.path);
            (
                !interrupted.contains(file.path.as_str()),
                guidance.learning && !reset_visits && state.visited.contains(&index[&file.path]),
                !advice.changed,
                std::cmp::Reverse(advice.priority),
                advice.signal.visits,
                !file.path.starts_with("src/"),
            )
        });
        let (cursor, lens, hunter_model) = self.pick(targets, &current, &interrupted)?;
        assert!(cursor < targets.len());
        let visit = index[&targets[cursor].path];
        assert!(visit < files.len());
        assert_eq!(files[visit].path, targets[cursor].path);
        assert!(reset_visits || state.revision == current);
        Ok(Selection {
            cursor,
            lens,
            hunter_model,
            visit,
            reset_visits,
            changes,
            changes_break,
        })
    }

    fn pick(&self, targets: &[&File], current: &str, interrupted: &BTreeSet<&str>) -> Result<Pick> {
        let Request {
            position,
            previous,
            hunters: (hunters_break, hunters_guards),
            now_ms,
            forced,
            ..
        } = self.request;
        let changed = &self.changes.changed;
        let guidance = &self.inventory.guidance;
        Ok(if let Some((target_path, flens, fmodel)) = forced {
            let pos = targets
                .iter()
                .position(|f| f.path == target_path)
                .context("target not eligible at revision")?;
            let chosen_lens = flens.unwrap_or(if changed.contains(target_path) {
                Lens::Guards
            } else {
                Lens::Break
            });
            (
                pos,
                chosen_lens,
                fmodel
                    .map(str::to_owned)
                    .or_else(|| hunters_break.first().map(|s| (*s).to_owned())),
            )
        } else if !guidance.learning {
            (
                if current == previous {
                    position % targets.len()
                } else {
                    0
                },
                Lens::Break,
                hunters_break.first().map(|s| (*s).to_owned()),
            )
        } else {
            let bandit_runs = self.runs();
            let bandit_targets = self.targets(targets, interrupted);
            if let Some(choice) = symbiote_core::pick_ucb(
                &bandit_targets,
                &bandit_runs,
                hunters_break,
                hunters_guards,
                now_ms,
            ) && let Some(pos) = targets.iter().position(|f| f.path == choice.target)
            {
                let model = (!choice.model.is_empty()).then_some(choice.model);
                (pos, choice.lens, model)
            } else {
                (
                    0,
                    Lens::Break,
                    hunters_break.first().map(|s| (*s).to_owned()),
                )
            }
        })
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
            "--format=",
            "--numstat",
            head,
        ];
        for line in self.repo.git(&log).unwrap_or_default().lines() {
            let mut fields = line.splitn(3, '\t');
            let mut count = || fields.next().and_then(|n| n.parse().ok()).unwrap_or(0_u32);
            let lines = count().saturating_add(count());
            if let Some(path) = fields.next() {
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
        cochange_buggy
    }

    fn runs(&self) -> Vec<BanditRun> {
        let state = &self.state;
        let history = &self.history;
        let mut bandit_runs = history.runs.clone();
        for job in &state.jobs {
            if !job.ticket.target.is_empty() {
                bandit_runs.push(symbiote_core::BanditRun {
                    target: job.ticket.target.clone(),
                    lens: job.lens.unwrap_or(symbiote_core::Lens::Break),
                    model: job.model.clone().unwrap_or_default(),
                    confirmed: false,
                    ended_ms: None,
                    in_flight: true,
                    epoch: symbiote_core::HARNESS_EPOCH,
                });
            }
        }
        let active = &bandit_runs[history.runs.len()..];
        assert!(active.iter().all(|r| r.in_flight && !r.confirmed));
        assert!(active.iter().all(|r| r.ended_ms.is_none()));
        assert!(bandit_runs.len() >= history.runs.len());
        assert!(bandit_runs.len() <= history.runs.len() + state.jobs.len());
        bandit_runs
    }

    fn sibling(&self, path: &str) -> bool {
        let state = &self.state;
        let guidance = &self.inventory.guidance;
        let history = &self.history;
        state.sibling_seeds.iter().any(|seed| {
            seed.source_target != path
                && (Path::new(path).parent() == Path::new(&seed.source_target).parent()
                    || guidance.related(path, &seed.source_target)
                    || history.groups.iter().any(|g| {
                        g.iter().any(|x| x == path) && g.iter().any(|x| x == &seed.source_target)
                    }))
        })
    }

    fn targets(&self, targets: &[&File], interrupted: &BTreeSet<&str>) -> Vec<BanditTarget> {
        let state = &self.state;
        let guidance = &self.inventory.guidance;
        let Changes {
            changed,
            changed_break,
            ..
        } = &self.changes;
        let recent_churn = self.churn();
        let cochange_buggy = self.cochanges();
        let mut active_targets: BTreeSet<String> =
            state.jobs.iter().map(|j| j.ticket.target.clone()).collect();
        for p in self.repo.pending_delivery_paths(state) {
            active_targets.insert(p);
        }
        let mut bandit_targets: Vec<BanditTarget> = targets
            .iter()
            .filter(|f| !active_targets.contains(f.path.as_str()))
            .map(|f| {
                let adv = self.advice(&f.path);
                let (commits, lines) = recent_churn.get(&f.path).copied().unwrap_or_default();
                let churn_boost = f64::from(commits.min(6)) * 0.15;
                let fresh = 1.0 + f64::from(lines.min(FRESH_LINES_MAX)) / 100.0;
                let cochange_boost = f64::from(
                    cochange_buggy
                        .get(f.path.as_str())
                        .copied()
                        .unwrap_or(0)
                        .min(4),
                ) * 0.25;
                let sibling_boost = if self.sibling(&f.path) { 1.5 } else { 0.0 };
                let size = (f.bytes as f64 / FULL_WEIGHT_BYTES).clamp(0.25, 1.0);
                let interest = guidance.area_weight(&f.path)
                    + churn_boost
                    + cochange_boost
                    + sibling_boost
                    + f64::from(adv.signal.prior_fixes.min(8)) * 0.25
                    + f64::from(adv.signal.regressions.min(4)) * 6.0
                    + f64::from(adv.signal.useful.min(4)) * 0.5
                    - f64::from(adv.signal.false_positives.min(4)) * 0.5;
                let weight = (interest * size * fresh).max(0.25);
                assert!(weight.is_finite());
                assert!(weight >= 0.25);
                BanditTarget {
                    target: f.path.clone(),
                    weight,
                    changed: changed.contains(f.path.as_str()),
                    changed_break: changed_break.contains(f.path.as_str()),
                    interrupted: interrupted.contains(f.path.as_str()),
                }
            })
            .collect();
        if bandit_targets.is_empty() {
            bandit_targets = targets
                .iter()
                .map(|f| BanditTarget {
                    target: f.path.clone(),
                    weight: guidance.area_weight(&f.path),
                    changed: changed.contains(f.path.as_str()),
                    changed_break: changed_break.contains(f.path.as_str()),
                    interrupted: interrupted.contains(f.path.as_str()),
                })
                .collect();
        }
        assert!(!bandit_targets.is_empty());
        assert!(bandit_targets.len() <= targets.len());
        bandit_targets
    }
}

impl Planning<'_> {
    fn interrupted(&self) -> BTreeSet<&str> {
        let state = &self.state;
        let base = &self.inventory.base;
        state
            .recent
            .iter()
            .filter(|r| {
                r.outcome == symbiote_core::Outcome::Interrupted
                    && r.ticket.base == *base
                    && (state.changes.contains(&r.ticket.target)
                        || state.changes_break.contains(&r.ticket.target))
            })
            .map(|r| r.ticket.target.as_str())
            .collect::<BTreeSet<_>>()
    }
}
