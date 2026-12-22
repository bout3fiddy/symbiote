use super::{Repo, state::atomic};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path};
use symbiote_core::Signals;

const POLICY_BYTES_MAX: usize = 64 * 1024;
const SEED_BYTES_MAX: usize = 2 * 1024 * 1024;
const FIXES_MAX: usize = 512;
const PATHS_MAX: usize = 64;
const PATH_BYTES_MAX: usize = 512;
const ANCESTORS_MAX: usize = 100_000;
const TRAINING_RUNS: u64 = 2048;
pub(crate) const FILES_PER_REPAIR: usize = PATHS_MAX;
const RULE_BYTES_MAX: usize = 320;
const RULES_MAX: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub path: String,
    pub expectation: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaWeight {
    pub path: String,
    pub weight: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Guidance {
    pub learning: bool,
    pub proposals_only: bool,
    pub max_files: usize,
    pub retain_regression: bool,
    pub include: Vec<String>,
    pub references: Vec<String>,
    pub exclude: Vec<String>,
    pub hardening_paths: Vec<String>,
    pub mutation_verify: Option<Vec<String>>,
    pub areas: Vec<AreaWeight>,
    pub rules: Vec<Rule>,
    pub groups: Vec<Vec<String>>,
}

impl Default for Guidance {
    fn default() -> Self {
        Self {
            learning: true,
            proposals_only: false,
            max_files: 1,
            retain_regression: false,
            include: vec![],
            references: vec![],
            exclude: vec![],
            hardening_paths: vec![],
            mutation_verify: None,
            areas: vec![],
            rules: vec![],
            groups: vec![],
        }
    }
}

fn valid(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= PATH_BYTES_MAX
        && !path.contains(['\\', '*'])
        && !path.chars().any(char::is_control)
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && !path.contains("//")
        && !path.contains("/./")
}

fn matches(path: &str, rule: &str) -> bool {
    let name = rule.trim_end_matches('/');
    path == name
        || path
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl Guidance {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=FILES_PER_REPAIR).contains(&self.max_files),
            "max_files outside the repair history format"
        );
        for group in [&self.include, &self.references] {
            ensure!(
                group.len() <= crate::project::FILES_MAX && group.iter().all(|p| valid(p)),
                "invalid scope"
            );
        }
        ensure!(
            self.exclude.len() <= RULES_MAX && self.exclude.iter().all(|p| valid(p)),
            "invalid exclusions"
        );
        ensure!(
            self.hardening_paths.len() <= RULES_MAX
                && self.hardening_paths.iter().all(|p| valid(p)),
            "invalid hardening paths"
        );
        if let Some(cmd) = &self.mutation_verify {
            ensure!(
                (1..=64).contains(&cmd.len())
                    && cmd.iter().all(|a| !a.is_empty()
                        && a.len() <= 1024
                        && !a.chars().any(char::is_control)),
                "invalid mutation verify command"
            );
        }
        ensure!(
            self.areas.len() <= RULES_MAX
                && self.areas.iter().all(|a| valid(&a.path)
                    && (1..=5).contains(&a.weight)
                    && a.focus.as_ref().is_none_or(|f| !f.trim().is_empty()
                        && f.len() <= RULE_BYTES_MAX
                        && !f.chars().any(char::is_control))
                    && a.files.len() <= FILES_PER_REPAIR
                    && a.files.iter().all(|p| valid(p) && !p.ends_with('/'))),
            "invalid area weights"
        );
        ensure!(
            self.rules.len() <= RULES_MAX
                && self.rules.iter().all(|r| valid(&r.path)
                    && !r.expectation.trim().is_empty()
                    && r.expectation.len() <= RULE_BYTES_MAX
                    && !r.expectation.chars().any(char::is_control)),
            "invalid behavior rule"
        );
        ensure!(
            self.groups.len() <= RULES_MAX
                && self
                    .groups
                    .iter()
                    .all(|g| (2..=FILES_PER_REPAIR).contains(&g.len())
                        && g.iter().all(|p| valid(p) && !p.ends_with('/'))
                        && g.iter().collect::<BTreeSet<_>>().len() == g.len()),
            "invalid file groups"
        );
        Ok(())
    }

    pub(crate) fn selected(&self, path: &str) -> bool {
        self.permits(path)
            && (self.include.is_empty() || self.include.iter().any(|e| matches(path, e)))
    }
    pub(crate) fn is_hardening(&self, path: &str) -> bool {
        self.hardening_paths.iter().any(|e| matches(path, e))
    }
    pub(crate) fn readable(&self, path: &str) -> bool {
        self.selected(path)
            || self.is_hardening(path)
            || self.references.iter().any(|e| matches(path, e))
    }
    pub(crate) fn permits(&self, path: &str) -> bool {
        !self.exclude.iter().any(|e| matches(path, e))
    }

    pub(crate) fn area_weight(&self, path: &str) -> f64 {
        self.areas
            .iter()
            .filter(|a| matches(path, &a.path))
            .map(|a| f64::from(a.weight))
            .fold(1.0_f64, f64::max)
    }

    pub(crate) fn area_focus(&self, path: &str) -> Option<String> {
        self.areas
            .iter()
            .find(|a| {
                a.focus.is_some() && (matches(path, &a.path) || a.files.iter().any(|f| f == path))
            })
            .and_then(|a| a.focus.clone())
    }

    pub(crate) fn area_peers(&self, path: &str) -> Vec<&str> {
        self.areas
            .iter()
            .filter(|a| matches(path, &a.path) || a.files.iter().any(|f| f == path))
            .flat_map(|a| a.files.iter().map(String::as_str))
            .filter(|&p| p != path)
            .collect()
    }

    pub(crate) fn explain(&self, path: &str, signal: Signals, changed: bool) -> Advice {
        Advice {
            learning: self.learning,
            changed,
            priority: signal.priority(changed),
            signal,
            prior_rules: vec![],
            fixed_here: vec![],
            refuted_claims: vec![],
            covered_rules: vec![],
            covered_notes: vec![],
            open_findings: vec![],
            sibling_seed: None,
            expectations: self
                .rules
                .iter()
                .filter(|r| matches(path, &r.path))
                .take(8)
                .map(|r| r.expectation.clone())
                .collect(),
        }
    }

    pub(crate) fn related(&self, first: &str, other: &str) -> bool {
        self.groups
            .iter()
            .any(|g| g.iter().any(|p| p == first) && g.iter().any(|p| p == other))
    }
}

pub(crate) const GUARDS_MAX: usize = 24;
const EPISODIC_MAX: usize = 12;
const COVERED_NOTES_MAX: usize = 6;
const OPEN_FINDINGS_MAX: usize = 24;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RefutedNote {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Advice {
    pub learning: bool,
    pub changed: bool,
    pub priority: i32,
    pub signal: Signals,
    pub expectations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixed_here: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refuted_claims: Vec<RefutedNote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_findings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sibling_seed: Option<crate::state::SiblingSeed>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Seed {
    commits: BTreeMap<String, Vec<String>>,
}

#[derive(Default)]
pub(crate) struct History {
    pub blocked: BTreeMap<String, u64>,
    pub landed: Vec<crate::Trace>,
    pub our_commits: BTreeSet<String>,
    pub refuted: Vec<(String, RefutedNote)>,
    pub covered: Vec<(String, symbiote_core::Lens, String)>,
    pub open: Vec<(String, String)>,
    pub runs: Vec<symbiote_core::BanditRun>,
    pub signals: BTreeMap<String, Signals>,
    pub groups: Vec<Vec<String>>,
}

pub(crate) fn bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "expected a file");
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "file exceeds {limit} bytes");
    Ok(bytes)
}

impl Repo {
    pub(crate) fn guidance(&self, committed: Option<&Guidance>) -> Result<Guidance> {
        let path = self.state_dir.join("policy.json");
        if !path.try_exists()? {
            return Ok(committed.cloned().unwrap_or_default());
        }
        let mut policy: Guidance = serde_json::from_slice(&bounded(&path, POLICY_BYTES_MAX)?)?;
        policy.validate()?;
        if let Some(base) = committed {
            policy.exclude.extend(base.exclude.clone());
            policy.rules.extend(base.rules.clone());
            policy.learning &= base.learning;
            policy.proposals_only |= base.proposals_only;
        }
        Ok(policy)
    }

    pub fn policy(&self, source: Option<&Path>) -> Result<Guidance> {
        if let Some(path) = source {
            let _guard = self.lock()?;
            self.state()?.idle()?;
            let policy: Guidance = serde_json::from_slice(&bounded(path, POLICY_BYTES_MAX)?)?;
            policy.validate()?;
            let data = serde_json::to_vec(&policy)?;
            ensure!(data.len() <= POLICY_BYTES_MAX, "policy too large");
            atomic(&self.state_dir, "policy.json", &data)?;
        }
        Ok(self.discover(None)?.guidance)
    }

    pub fn learn(&self, file: &Path) -> Result<serde_json::Value> {
        let _guard = self.lock()?;
        self.state()?.idle()?;
        let data = String::from_utf8(bounded(file, POLICY_BYTES_MAX)?)?;
        let hashes: BTreeSet<_> = data
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        ensure!(
            hashes.len() <= FIXES_MAX
                && hashes.iter().all(
                    |h| (8..=64).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit())
                ),
            "expected up to {FIXES_MAX} repair commit hashes"
        );
        let base = self.base()?;
        let refs = String::from_utf8(self.bytes(
            &[
                "rev-list",
                "--no-merges",
                &format!("--max-count={ANCESTORS_MAX}"),
                &base.head,
            ],
            vec![],
            ANCESTORS_MAX * 65,
        )?)?;
        let mut seed = Seed::default();
        for h in hashes {
            let mut candidates = refs.lines().filter(|v| v.starts_with(h));
            let full = candidates
                .next()
                .with_context(|| format!("{h} is not a recent non-merge ancestor"))?;
            ensure!(candidates.next().is_none(), "ambiguous commit {h}");
            let changes = self.git(&[
                "diff-tree",
                "--root",
                "--no-commit-id",
                "-r",
                "--no-renames",
                "--name-only",
                "-z",
                full,
            ])?;
            let paths: Vec<_> = changes.split_terminator('\0').map(String::from).collect();
            ensure!(
                paths.len() <= PATHS_MAX && paths.iter().all(|p| valid(p)),
                "unsupported paths in {h}"
            );
            seed.commits.insert(full.to_string(), paths);
        }
        let bytes = serde_json::to_vec(&seed)?;
        ensure!(bytes.len() <= SEED_BYTES_MAX, "seed too large");
        ensure!(self.base()? == base, "base changed");
        atomic(&self.state_dir, "seed.json", &bytes)?;
        Ok(
            serde_json::json!({"base":base,"repairs":seed.commits.len(),"distinct_paths":seed.commits.values().flatten().collect::<BTreeSet<_>>().len()}),
        )
    }

    fn seed(&self) -> Result<Seed> {
        let path = self.state_dir.join("seed.json");
        if !path.try_exists()? {
            return Ok(Seed::default());
        }
        let seed: Seed = serde_json::from_slice(&bounded(&path, SEED_BYTES_MAX)?)?;
        ensure!(
            seed.commits.len() <= FIXES_MAX
                && seed
                    .commits
                    .iter()
                    .all(|(id, paths)| matches!(id.len(), 40 | 64)
                        && id.bytes().all(|b| b.is_ascii_hexdigit())
                        && paths.len() <= PATHS_MAX
                        && paths.iter().all(|p| valid(p))),
            "invalid seed"
        );
        Ok(seed)
    }

    pub(crate) fn seed_overview(&self) -> Result<serde_json::Value> {
        let seed = self.seed()?;
        let mut files = BTreeMap::<&str, usize>::new();
        for path in seed.commits.values().flatten() {
            *files.entry(path.as_str()).or_default() += 1;
        }
        let mut entries: Vec<_> = files.into_iter().collect();
        entries.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let paths = entries.len();
        entries.truncate(20);
        Ok(
            serde_json::json!({"commits":seed.commits.len(),"distinct_paths":paths,"most_changed":entries}),
        )
    }

    pub(crate) fn history(&self, policy: &Guidance) -> Result<History> {
        let model_self_failure = |trace: &crate::Trace| -> bool {
            let reason = trace
                .stages
                .last()
                .and_then(|s| s.meter.reason.as_deref())
                .or_else(|| {
                    trace
                        .stages
                        .iter()
                        .find(|s| s.action == symbiote_core::Action::Hunt)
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
        };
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
        let base = self.base()?;
        let traces = self.traces(TRAINING_RUNS)?;
        let mut landed_keys = std::collections::BTreeSet::<(String, String)>::new();
        let mut came_back_keys = std::collections::BTreeSet::<(String, String)>::new();
        for trace in traces.iter().rev() {
            if trace.run.base.branch != base.branch {
                continue;
            }
            if let Some(fp) = &trace.fingerprint {
                let key = (trace.run.base.branch.clone(), fp.clone());
                if trace
                    .stages
                    .iter()
                    .any(|s| s.action == symbiote_core::Action::Prove && s.result == "reproduced")
                    && landed_keys.contains(&key)
                {
                    came_back_keys.insert(key.clone());
                }
                if trace.outcome == Some(symbiote_core::Outcome::Landed) {
                    if trace.feedback == Some(symbiote_core::Feedback::Regressed)
                        || trace.delivery.as_ref().is_some_and(|d| {
                            d.gate == symbiote_core::accept::Gate::Failed && d.merged.is_some()
                        })
                    {
                        came_back_keys.insert(key.clone());
                    }
                    landed_keys.insert(key);
                }
            }
        }
        for trace in traces {
            if let Some(outcome) = trace.outcome {
                if trace.run.base.branch != base.branch {
                    continue;
                }
                if trace.run.base == base
                    && (trace.feedback == Some(symbiote_core::Feedback::FalsePositive)
                        || matches!(
                            outcome,
                            symbiote_core::Outcome::Ready | symbiote_core::Outcome::Declined
                        ))
                    && let Some(key) = &trace.fingerprint
                {
                    history.blocked.entry(key.clone()).or_insert(trace.run.id);
                }
                let signal = history.signals.entry(trace.run.target.clone()).or_default();
                let post_merge_failed = trace.delivery.as_ref().is_some_and(|d| {
                    d.gate == symbiote_core::accept::Gate::Failed && d.merged.is_some()
                });
                if post_merge_failed && trace.feedback.is_none() {
                    signal.record(
                        trace.run.base == base,
                        symbiote_core::Outcome::Rejected,
                        None,
                    );
                } else {
                    signal.record(trace.run.base == base, outcome, trace.feedback);
                }
                let hunt_stage = trace
                    .stages
                    .iter()
                    .find(|s| s.action == symbiote_core::Action::Hunt);
                let self_failed =
                    outcome == symbiote_core::Outcome::Interrupted && model_self_failure(&trace);
                if let Some(hunt) = hunt_stage
                    && let Some(model) = &hunt.meter.model
                    && (!matches!(
                        outcome,
                        symbiote_core::Outcome::Interrupted
                            | symbiote_core::Outcome::BaselineFailed
                            | symbiote_core::Outcome::Stale
                    ) || self_failed)
                {
                    let came_back = trace.feedback == Some(symbiote_core::Feedback::Regressed)
                        || post_merge_failed
                        || trace.fingerprint.as_ref().is_some_and(|fp| {
                            came_back_keys.contains(&(trace.run.base.branch.clone(), fp.clone()))
                        });
                    let confirmed = !self_failed
                        && trace.stages.iter().any(|s| {
                            s.action == symbiote_core::Action::Judge && s.result == "approved"
                        })
                        && trace.feedback != Some(symbiote_core::Feedback::FalsePositive)
                        && outcome != symbiote_core::Outcome::Declined
                        && !came_back;
                    let mut usd = 0.0_f64;
                    for s in trace
                        .stages
                        .iter()
                        .filter(|s| s.action == symbiote_core::Action::Hunt)
                    {
                        let calls = if s.meter.calls.is_empty() {
                            std::slice::from_ref(&s.meter)
                        } else {
                            s.meter.calls.as_slice()
                        };
                        for c in calls {
                            usd += c
                                .reported_usd
                                .or_else(|| c.estimated_nano_usd.map(|n| n as f64 / 1e9))
                                .unwrap_or(0.0);
                        }
                    }
                    history.runs.push(symbiote_core::BanditRun {
                        target: trace.run.target.clone(),
                        lens: trace.lens.unwrap_or(symbiote_core::Lens::Break),
                        model: model.clone(),
                        confirmed,
                        usd,
                        ended_ms: trace.finished_ms,
                        in_flight: false,
                        epoch: trace.harness_epoch,
                    });
                }
                if post_merge_failed && trace.feedback.is_none() {
                    continue;
                }
                if let Some(note) = &trace.covered
                    && !note.trim().is_empty()
                {
                    history.covered.push((
                        trace.run.target.clone(),
                        trace.lens.unwrap_or(symbiote_core::Lens::Break),
                        note.clone(),
                    ));
                }
                if matches!(
                    outcome,
                    symbiote_core::Outcome::Ready
                        | symbiote_core::Outcome::NoRepair
                        | symbiote_core::Outcome::Regression
                        | symbiote_core::Outcome::Rejected
                ) && trace.feedback != Some(symbiote_core::Feedback::FalsePositive)
                    && let Some(title) = &trace.title
                {
                    history.open.push((trace.run.target.clone(), title.clone()));
                }
                if outcome == symbiote_core::Outcome::Refuted
                    && let Some(title) = &trace.title
                {
                    let judge = trace
                        .stages
                        .iter()
                        .rev()
                        .find(|s| s.action == symbiote_core::Action::Judge);
                    let reason = judge
                        .and_then(|s| s.meter.summary.clone().or_else(|| s.meter.reason.clone()));
                    history.refuted.push((
                        trace.run.target.clone(),
                        RefutedNote {
                            title: title.clone(),
                            reason,
                        },
                    ));
                }
                if outcome == symbiote_core::Outcome::Landed
                    && trace.feedback != Some(symbiote_core::Feedback::FalsePositive)
                {
                    if let Some(sha) = trace.delivery.as_ref().and_then(|d| d.merged.as_ref()) {
                        history.our_commits.insert(sha.clone());
                    }
                    if let Some(p) = &trace.run.proposal {
                        history.our_commits.insert(p.commit.clone());
                    }
                    history.groups.push(trace.changed.clone());
                    history.landed.push(trace);
                }
            }
        }
        Ok(history)
    }
}

impl Repo {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn populate_episodic(
        &self,
        history: &History,
        state: &crate::State,
        base: &crate::Base,
        primary: &str,
        lens: symbiote_core::Lens,
        guards: &[(u64, symbiote_core::Claim)],
        advice: &mut Advice,
    ) {
        let same_area =
            |p: &str| p == primary || Path::new(p).parent() == Path::new(primary).parent();
        let mut landed_refs: Vec<&crate::Trace> = history.landed.iter().collect();
        landed_refs.sort_by_key(|t| !same_area(&t.run.target));
        for trace in landed_refs {
            let Some(title) = &trace.title else {
                continue;
            };
            let sha = trace
                .delivery
                .as_ref()
                .and_then(|d| d.merged.as_deref())
                .or_else(|| trace.run.proposal.as_ref().map(|p| p.commit.as_str()));
            if let Some(sha) = sha
                && self
                    .git(&["merge-base", "--is-ancestor", sha, &base.head])
                    .is_err()
            {
                continue;
            }
            if !advice.fixed_here.contains(title) {
                advice.fixed_here.push(title.clone());
                if advice.fixed_here.len() == EPISODIC_MAX {
                    break;
                }
            }
        }
        let mut refuted_refs: Vec<&(String, RefutedNote)> = history.refuted.iter().collect();
        refuted_refs.sort_by_key(|(t, _)| !same_area(t));
        for (_, note) in refuted_refs {
            if !advice.refuted_claims.iter().any(|n| n.title == note.title) {
                advice.refuted_claims.push(note.clone());
                if advice.refuted_claims.len() == EPISODIC_MAX {
                    break;
                }
            }
        }
        for (_, claim) in guards {
            if !advice.covered_rules.contains(&claim.title) {
                advice.covered_rules.push(claim.title.clone());
                if advice.covered_rules.len() == EPISODIC_MAX {
                    break;
                }
            }
        }
        for (target, run_lens, note) in &history.covered {
            if *run_lens == lens && same_area(target) && !advice.covered_notes.contains(note) {
                advice.covered_notes.push(note.clone());
                if advice.covered_notes.len() == COVERED_NOTES_MAX {
                    break;
                }
            }
        }
        let mut open_pairs: Vec<(&str, &str)> = state
            .proven
            .iter()
            .map(|p| (p.target.as_str(), p.title.as_str()))
            .chain(
                history
                    .open
                    .iter()
                    .map(|(t, title)| (t.as_str(), title.as_str())),
            )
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
    }

    pub(crate) fn guards(
        &self,
        history: &History,
        target: &str,
        runtime: crate::Runtime,
        base: &crate::Base,
    ) -> Result<Vec<(u64, symbiote_core::Claim)>> {
        let mut guards = vec![];
        let mut seen = BTreeSet::new();
        for t in history
            .landed
            .iter()
            .filter(|t| t.run.target == target && t.runtime == Some(runtime))
        {
            let Some(proposal) = &t.run.proposal else {
                continue;
            };
            let sha = t
                .delivery
                .as_ref()
                .and_then(|d| d.merged.as_ref())
                .unwrap_or(&proposal.commit);
            ensure!(
                sha.len() == base.head.len() && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid repair commit"
            );
            if self
                .git(&["merge-base", sha, &base.head])
                .context("sync the checkout with the merged revision before replaying repairs")?
                != *sha
            {
                continue;
            }
            let key = t
                .fingerprint
                .as_ref()
                .context("missing probe fingerprint")?;
            if !seen.insert(key) {
                continue;
            }
            let info = self.inspect(t.run.id, true)?;
            let claim: symbiote_core::Claim =
                serde_json::from_value(info["evidence"]["candidate"]["proof"]["claim"].clone())?;
            ensure!(
                claim.probe.len() <= crate::PROBE_BYTES_MAX
                    && *key == crate::journal::fingerprint(target, &claim.probe),
                "changed regression evidence"
            );
            if claim.existing.is_none() {
                guards.push((t.run.id, claim));
            }
            if guards.len() == GUARDS_MAX {
                break;
            }
        }
        Ok(guards)
    }
}

impl Repo {
    pub fn coverage(&self, runtime: Option<crate::Runtime>) -> Result<serde_json::Value> {
        use serde_json::json;
        let inventory = self.discover(runtime)?;
        let current = inventory
            .selection(&self.state()?)
            .context("select a runtime with --runtime")?;
        let scope = inventory.path_scope(current);
        let seed = self.seed()?;
        let mut files = BTreeMap::new();
        let mut commits = vec![];
        let mut any = 0;
        let mut all = 0;
        let mut above = 0;
        let max = inventory.guidance.max_files;
        for (sha, paths) in seed.commits {
            let mut eligible = 0;
            let mut hardening = 0;
            for path in &paths {
                let is_harden = inventory.guidance.is_hardening(path)
                    || (!inventory.guidance.hardening_paths.is_empty()
                        && inventory.is_test_path(current, path)
                        && inventory.guidance.readable(path));
                let raw_reason = scope.get(path.as_str()).copied().unwrap_or("missing");
                let reason = if raw_reason != "eligible" && is_harden {
                    "hardening"
                } else {
                    raw_reason
                };
                let (_, count) = files.entry(path.clone()).or_insert((reason, 0usize));
                *count += 1;
                eligible += usize::from(reason == "eligible");
                hardening += usize::from(reason == "hardening");
            }
            let covered = eligible + hardening;
            let fits = eligible > 0 && covered == paths.len() && covered <= max;
            all += usize::from(fits);
            any += usize::from(eligible > 0);
            above += usize::from(covered > max);
            commits.push(json!({"commit":sha,"eligible":eligible,"hardening":hardening,"above_limit":covered>max,"all_paths_fit":fits,"paths":paths}));
        }
        let paths = files
            .into_iter()
            .map(|(path, (reason, repairs))| (path, json!({"scope":reason,"repairs":repairs})))
            .collect::<BTreeMap<_, _>>();
        Ok(
            json!({"base":inventory.base,"runtime":current,"max_files":max,
             "proposals_only":inventory.guidance.proposals_only,"provider_calls":0,
             "summary":{"commits":commits.len(),"any_eligible":any,"above_limit":above,"all_paths_fit":all,
             "eligible_sources":scope.values().filter(|v|**v=="eligible").count()},
             "paths":paths,"repairs":commits}),
        )
    }
}
