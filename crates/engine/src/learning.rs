mod economy;
pub(crate) use economy::Episodes;
mod history;
mod map;
mod share;
pub use share::Grant;
mod proven;
mod search;
mod standing;
pub(crate) use search::{File, searches};

use super::{Repo, profile::valid_arglist, project::skips, state::atomic};
use anyhow::{Context, Result, ensure};
pub use proven::{DRAFT_LEADS_SQL, DRAFT_MIN_SQL};
pub(crate) use proven::{Proven, SECOND_READER};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path};
use symbiote_core::{Action, Signals};

const POLICY_BYTES_MAX: usize = 64 * 1024;
const SEED_BYTES_MAX: usize = 2 * 1024 * 1024;
const FIXES_MAX: usize = 512;
const PATHS_MAX: usize = 64;
const PATH_BYTES_MAX: usize = 512;
const ANCESTORS_MAX: usize = 100_000;
const SILENCES_MAX: usize = 2;
pub(crate) const FILES_PER_REPAIR: usize = PATHS_MAX;
const RULE_BYTES_MAX: usize = 320;
const RULES_MAX: usize = 64;
const EXPECTATIONS_MAX: usize = 8;
const SEED_OVERVIEW_PATHS_MAX: usize = 20;

const START_TRIES_MAX: u8 = 100;
const IDLE_POLICY: &str = "policy_idle.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub path: String,
    pub expectation: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaWeight {
    pub path: String,
    pub weight: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    pub after: BTreeMap<Action, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub starts: BTreeMap<Action, BTreeMap<String, [u8; 2]>>,
    pub areas: Vec<AreaWeight>,
    pub rules: Vec<Rule>,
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
            after: BTreeMap::new(),
            idle: None,
            starts: BTreeMap::new(),
            areas: vec![],
            rules: vec![],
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
    assert!(!path.is_empty());
    assert!(!name.is_empty());
    path == name
        || path
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn nearest(path: &str, rules: &[String]) -> Option<usize> {
    let named = rules.iter().filter(|rule| matches(path, rule));
    let nearest = named.map(|rule| rule.trim_end_matches('/').len()).max();
    assert!(!path.is_empty());
    assert!(nearest.is_none_or(|length| length <= path.len()));
    nearest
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
        let commands = self.mutation_verify.iter().chain(&self.idle);
        let mut commands = commands.chain(self.after.values());
        ensure!(
            commands.all(|args| valid_arglist(args)),
            "invalid command in the policy"
        );
        ensure!(
            self.after.keys().all(|step| *step == Action::Repair),
            "after takes only the step repair"
        );
        let mut starts = self.starts.values().flatten();
        ensure!(
            starts.all(|(model, [right, tries])| !model.is_empty()
                && right <= tries
                && *tries <= START_TRIES_MAX),
            "a start is at most {START_TRIES_MAX} tries and how many of them were right"
        );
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
        Ok(())
    }

    pub(crate) fn selected(&self, path: &str) -> bool {
        self.permits(path)
            && (self.include.is_empty() || self.include.iter().any(|e| matches(path, e)))
    }
    pub(crate) fn is_hardening(&self, path: &str) -> bool {
        self.hardening_paths.iter().any(|e| matches(path, e))
    }
    pub(crate) fn fix_files_max(&self, bugs: usize) -> usize {
        let files_max = self.max_files + usize::from(self.retain_regression);
        assert!(self.max_files > 0);
        symbiote_core::pile::room(files_max, bugs).min(FILES_PER_REPAIR)
    }
    pub(crate) fn readable(&self, path: &str) -> bool {
        self.selected(path) || self.is_hardening(path) || self.referenced(path)
    }
    pub(crate) fn allows_document(&self, path: &str) -> bool {
        self.permits(path) || self.referenced(path)
    }
    pub(crate) fn referenced(&self, path: &str) -> bool {
        let reference = nearest(path, &self.references);
        reference.is_some() && reference >= nearest(path, &self.exclude)
    }
    pub(crate) fn repairs(&self, path: &str) -> bool {
        let is_read_only = nearest(path, &self.references) > nearest(path, &self.include);
        let repairs = self.selected(path) && !self.is_hardening(path) && !is_read_only;
        assert!(!repairs || self.allows_document(path));
        assert!(repairs || !path.is_empty());
        repairs
    }
    pub(crate) fn permits(&self, path: &str) -> bool {
        !self.exclude.iter().any(|e| matches(path, e))
    }

    pub(crate) fn takes_update(&self, update: &symbiote_core::Update) -> bool {
        let paths = update.paths();
        let is_outer = |path: &str| !path.contains('/');
        assert!(!paths.is_empty());
        assert!(paths.len() <= 2);
        paths
            .into_iter()
            .all(|path| self.selected(path) || is_outer(path) && self.permits(path))
    }

    pub(crate) fn area_weight(&self, path: &str) -> u8 {
        assert!(!path.is_empty());
        let areas = self.areas.iter().filter(|area| matches(path, &area.path));
        let weight = areas.map(|area| area.weight).max().unwrap_or(1);
        assert!((1..=5).contains(&weight));
        weight
    }

    pub(crate) fn area_focus(&self, path: &str) -> Option<String> {
        let is_near = |area: &&AreaWeight| {
            matches(path, &area.path) || area.files.iter().any(|file| file == path)
        };
        let areas = self.areas.iter().filter(is_near);
        let focus = areas.filter_map(|area| area.focus.clone()).next();
        assert!(focus.as_ref().is_none_or(|focus| !focus.is_empty()));
        assert!(
            focus
                .as_ref()
                .is_none_or(|focus| focus.len() <= RULE_BYTES_MAX)
        );
        focus
    }

    pub(crate) fn explain(&self, path: &str, signal: Signals) -> Advice {
        let advice = Advice {
            learning: self.learning,
            signal,
            prior_rules: vec![],
            fixed_here: vec![],
            refuted_claims: vec![],
            covered_rules: vec![],
            covered_notes: vec![],
            open_findings: vec![],
            expectations: self
                .rules
                .iter()
                .filter(|r| matches(path, &r.path))
                .take(EXPECTATIONS_MAX)
                .map(|r| r.expectation.clone())
                .collect(),
        };
        assert!(advice.expectations.len() <= EXPECTATIONS_MAX);
        assert!(
            advice
                .expectations
                .iter()
                .all(|rule| rule.len() <= RULE_BYTES_MAX)
        );
        advice
    }
}

pub(crate) const GUARDS_MAX: usize = 24;
pub const GUARDS_ALL_MAX: usize = 2 * GUARDS_MAX;
pub const CHECKS_MAX: usize = GUARDS_ALL_MAX + 48;
pub(crate) const MISSED_TESTS_MAX: usize = 3;
pub const NEIGHBORS_MAX: usize = MISSED_TESTS_MAX + symbiote_core::pile::LISTED_MAX;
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
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Seed {
    commits: BTreeMap<String, Vec<String>>,
}

#[derive(Default)]
pub(crate) struct Quick {
    pub ms: u64,
    pub caught: u64,
}

#[derive(Default)]
pub(crate) struct History {
    pub lens: symbiote_core::Lens,
    pub blocked: BTreeMap<String, u64>,
    pub landed: Vec<crate::Trace>,
    pub refuted: Vec<(String, RefutedNote)>,
    pub covered: Vec<(String, symbiote_core::Lens, String)>,
    pub open: Vec<(String, String)>,
    pub standings: symbiote_core::standing::Standings,
    pub economy: symbiote_core::economy::Economy,
    pub searches: symbiote_core::economy::Searches,
    pub looks: Vec<(String, Option<symbiote_core::Severity>, u64, f64)>,
    pub signals: BTreeMap<String, Signals>,
    pub refusals: Vec<String>,
    pub quick: BTreeMap<String, Quick>,
    heard: BTreeMap<u64, Vec<bool>>,
    proven: Proven,
}

pub fn bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let cap = u64::try_from(limit)?
        .checked_add(1)
        .context("read limit too large")?;
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "expected a file");
    let mut bytes = Vec::new();
    let count = file.take(cap).read_to_end(&mut bytes)?;
    assert_eq!(count, bytes.len());
    assert!(bytes.len() as u64 <= cap);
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
        let idle = self.state_dir.join(IDLE_POLICY);
        if idle.try_exists()? {
            policy.idle = serde_json::from_slice(&bounded(&idle, POLICY_BYTES_MAX)?)?;
        }
        policy.validate()?;
        if let Some(base) = committed {
            policy.exclude.extend(base.exclude.clone());
            policy.rules.extend(base.rules.clone());
            policy.learning &= base.learning;
            policy.proposals_only |= base.proposals_only;
            assert!(base.learning || !policy.learning);
            assert!(!base.proposals_only || policy.proposals_only);
            assert!(policy.exclude.ends_with(&base.exclude));
            assert!(policy.rules.len() <= RULES_MAX * 2);
        }
        Ok(policy)
    }

    pub fn policy(&self, source: Option<&Path>) -> Result<Guidance> {
        if let Some(path) = source {
            let policy: Guidance = serde_json::from_slice(&bounded(path, POLICY_BYTES_MAX)?)?;
            policy.validate()?;
            self.change(|_| self.keep(policy))?;
        }
        Ok(self.discover(None)?.guidance)
    }

    fn keep(&self, mut policy: Guidance) -> Result<()> {
        assert!(self.state_dir.is_absolute());
        assert!((1..=FILES_PER_REPAIR).contains(&policy.max_files));
        let is_stored = self.state_dir.join("policy.json").try_exists()?;
        let known = self.guidance(None).ok().filter(|_| is_stored);
        let known = known.map(|known| Guidance {
            starts: policy.starts.clone(),
            ..known
        });
        let known = known.map(|known| serde_json::to_vec(&known)).transpose()?;
        assert!(is_stored || known.is_none());
        if known != Some(serde_json::to_vec(&policy)?) {
            self.idle()?;
        }
        let idle = serde_json::to_vec(&policy.idle.take())?;
        let data = serde_json::to_vec(&policy)?;
        ensure!(data.len() <= POLICY_BYTES_MAX, "policy too large");
        atomic(&self.state_dir, IDLE_POLICY, &idle)?;
        atomic(&self.state_dir, "policy.json", &data)
    }

    pub fn learn(&self, file: &Path) -> Result<serde_json::Value> {
        self.idle()?;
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
        let hash_count = hashes.len();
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
            ensure!(
                full.len() == base.head.len() && full.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid repair revision"
            );
            seed.commits.insert(full.to_string(), paths);
        }
        assert!(seed.commits.len() <= hash_count);
        assert_eq!(seed.commits.is_empty(), hash_count == 0);
        let bytes = serde_json::to_vec(&seed)?;
        ensure!(bytes.len() <= SEED_BYTES_MAX, "seed too large");
        ensure!(self.base()? == base, "base changed");
        atomic(&self.state_dir, "seed.json", &bytes)?;
        Ok(serde_json::json!({
            "base":base,
            "repairs":seed.commits.len(),
            "distinct_paths":seed.commits.values().flatten().collect::<BTreeSet<_>>().len()
        }))
    }

    pub(crate) fn seed(&self) -> Result<Seed> {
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
        assert!(paths <= seed.commits.len() * PATHS_MAX);
        entries.truncate(SEED_OVERVIEW_PATHS_MAX);
        assert_eq!(entries.len(), paths.min(SEED_OVERVIEW_PATHS_MAX));
        assert!(entries.windows(2).all(|pair| pair[0].1 >= pair[1].1));
        Ok(serde_json::json!({
            "commits":seed.commits.len(),"distinct_paths":paths,"most_changed":entries
        }))
    }
}

pub(crate) struct Focus<'a> {
    pub primary: &'a str,
    pub lens: symbiote_core::Lens,
    pub guards: &'a [(u64, symbiote_core::Claim)],
}

impl Repo {
    pub(crate) fn populate_episodic(
        &self,
        history: &History,
        base: &crate::Base,
        focus: Focus<'_>,
        advice: &mut Advice,
    ) {
        let Focus {
            primary,
            lens,
            guards,
        } = focus;
        assert!(guards.len() <= GUARDS_MAX);
        assert!(advice.refuted_claims.is_empty());
        assert!(advice.covered_rules.is_empty());
        assert!(advice.covered_notes.is_empty());
        let same_area = |p: &str| Path::new(p).parent() == Path::new(primary).parent();
        self.prior_repairs(history, base, same_area, advice);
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
        history.open_findings(primary, advice);
        assert!(advice.refuted_claims.len() <= EPISODIC_MAX);
        assert!(advice.covered_rules.len() <= EPISODIC_MAX);
        assert!(advice.covered_notes.len() <= COVERED_NOTES_MAX);
        assert!(advice.covered_rules.len() <= guards.len());
        assert!(advice.refuted_claims.len() <= history.refuted.len());
    }

    fn prior_repairs(
        &self,
        history: &History,
        base: &crate::Base,
        same_area: impl Fn(&str) -> bool,
        advice: &mut Advice,
    ) {
        assert!(advice.fixed_here.is_empty());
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
        assert!(advice.fixed_here.len() <= EPISODIC_MAX);
        assert!(advice.fixed_here.len() <= history.landed.len());
    }

    fn has_test(&self, fix: &serde_json::Value, trace: &crate::Trace, ends: [&str; 2]) -> bool {
        let name = fix["edit"]["test"].as_str().unwrap_or_default();
        assert!(ends.iter().all(|end| !end.is_empty()));
        assert!(trace.runtime.is_some());
        let is_test = |path: &&String| trace.runtime.is_some_and(|runtime| runtime.is_test(path));
        let is_run = |path: &String| {
            let text = |end| self.git(&["show", &format!("{end}:{path}")]).ok();
            let texts = text(ends[0]).zip(text(ends[1]));
            texts.is_some_and(|(old, new)| new.contains(name) && skips(&new) <= skips(&old))
        };
        !name.is_empty() && trace.changed.iter().filter(is_test).any(is_run)
    }

    pub(crate) fn guards(
        &self,
        history: &History,
        targets: &[&str],
        runtime: crate::Runtime,
        base: &crate::Base,
    ) -> Result<Vec<(u64, symbiote_core::Claim)>> {
        let mut guards = vec![];
        let mut seen = BTreeSet::new();
        let is_near =
            |t: &&crate::Trace| targets.contains(&&*t.run.target) && t.runtime == Some(runtime);
        for t in history.landed.iter().filter(is_near) {
            assert_eq!(t.outcome, Some(symbiote_core::Outcome::Landed));
            ensure!(
                t.run.base.branch == base.branch,
                "branch changed while loading history"
            );
            let merged = t.delivery.as_ref().and_then(|d| d.merged.as_ref());
            let Some(sha) = merged.or(t.run.proposal.as_ref().map(|own| &own.commit)) else {
                continue;
            };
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
            if !seen.insert(key) || history.is_silent(t.run.id) {
                continue;
            }
            let info = self.inspect(t.run.id, true)?;
            let fix = &info["evidence"]["candidate"];
            if self.has_test(fix, t, [sha, &base.head]) {
                continue;
            }
            let claim: symbiote_core::Claim =
                serde_json::from_value(fix["proof"]["claim"].clone())?;
            let fingerprint = crate::journal::claim_fingerprint(
                &t.run.target,
                &claim.probe,
                claim.existing.as_deref(),
                &claim.title,
            );
            ensure!(
                claim.probe.len() <= crate::PROBE_BYTES_MAX && *key == fingerprint,
                "changed regression evidence"
            );
            if claim.existing.is_none() && fix["proof"]["update"].is_null() {
                guards.push((t.run.id, claim));
            }
            if guards.len() == GUARDS_MAX {
                break;
            }
        }
        assert!(guards.len() <= GUARDS_MAX);
        assert!(guards.len() <= seen.len());
        assert!(guards.iter().all(|(_, claim)| claim.existing.is_none()));
        assert!(guards.iter().all(|(run, _)| !history.is_silent(*run)));
        Ok(guards)
    }
}

impl crate::Snapshot {
    pub fn guarded(
        &self,
        plan: &crate::Plan,
        listed: &[symbiote_core::pile::Listed],
        patches: &[crate::Patch],
    ) -> Result<crate::Plan> {
        let mut plan = plan.clone();
        let mut beside = vec![];
        for one in listed {
            let recipe = self.repo.listed_recipe(&plan, &one.target, one.run)?;
            let recipe = plan
                .seated(recipe, patches)
                .context("a probe file already exists")?;
            plan.replays.insert(one.run, recipe);
        }
        let targets = listed.iter().map(|one| &one.target);
        for path in targets.chain(patches.iter().map(|patch| &patch.path)) {
            if *path != plan.target && plan.editable.contains_key(path) && !beside.contains(path) {
                beside.push(path.clone());
            }
        }
        if beside.is_empty() || plan.undo.is_some() {
            return Ok(plan);
        }
        assert!(plan.guards.len() <= GUARDS_MAX);
        let policy = Guidance {
            learning: plan.advice.learning,
            ..Guidance::default()
        };
        let history = self
            .repo
            .history(&policy, Default::default(), Some(&plan.base))?;
        let runtime = plan.recipe.runtime;
        let mut files = vec![];
        for path in beside {
            let recipe = plan.beside(Some(&path))?;
            for command in &recipe.checks {
                if !plan.recipe.checks.contains(command) {
                    plan.recipe.checks.push(command.clone());
                }
            }
            if let Some(recipe) = plan.seated(recipe, patches) {
                let guards = self.repo.guards(&history, &[&path], runtime, &plan.base)?;
                files.push((recipe, guards));
            }
        }
        let turns = (0..GUARDS_MAX).flat_map(|nr| {
            files
                .iter()
                .filter_map(move |(recipe, guards)| Some((recipe, guards.get(nr)?)))
        });
        let more = NEIGHBORS_MAX + usize::from(plan.mutation_verify.is_some());
        let used = plan.recipe.checks.len() + more + symbiote_core::REPLAYS;
        plan.guards.truncate(CHECKS_MAX.saturating_sub(used));
        let room = CHECKS_MAX.saturating_sub(used + plan.guards.len());
        for (recipe, guard) in turns.take(room.min(GUARDS_MAX)) {
            plan.guards.push(guard.clone());
            plan.replays.insert(guard.0, recipe.clone());
        }
        assert!(plan.guards.len() <= GUARDS_ALL_MAX);
        assert!(plan.guards.iter().all(|(run, _)| *run > 0));
        Ok(plan)
    }
}

impl Repo {
    pub fn coverage(&self, runtime: Option<crate::Runtime>) -> Result<serde_json::Value> {
        use serde_json::json;
        let inventory = self.discover(runtime)?;
        let current = inventory.selection();
        let scope = inventory.path_scope(current);
        let access = inventory.access(current);
        let seed = self.seed()?;
        let mut files = BTreeMap::new();
        let seed_count = seed.commits.len();
        let mut commits = Vec::with_capacity(seed_count);
        let mut any = 0;
        let mut all = 0;
        let mut above = 0;
        let max = inventory.guidance.fix_files_max(1);
        for (sha, paths) in seed.commits {
            let mut eligible = 0;
            let mut hardening = 0;
            for path in &paths {
                let reason = access(path);
                let (_, count) = files.entry(path.clone()).or_insert((reason, 0usize));
                *count += 1;
                eligible += usize::from(reason == "eligible");
                hardening += usize::from(reason == "hardening");
            }
            let covered = eligible + hardening;
            assert!(covered <= paths.len());
            let fits = eligible > 0 && covered == paths.len() && covered <= max;
            all += usize::from(fits);
            any += usize::from(eligible > 0);
            above += usize::from(covered > max);
            commits.push(json!({
                "commit":sha,"eligible":eligible,"hardening":hardening,
                "above_limit":covered>max,"all_paths_fit":fits,"paths":paths
            }));
        }
        assert_eq!(commits.len(), seed_count);
        assert!(all <= any);
        assert!(any <= seed_count);
        assert!(above + all <= seed_count);
        assert!(files.len() <= seed_count * PATHS_MAX);
        let paths = files
            .into_iter()
            .map(|(path, (reason, repairs))| (path, json!({"scope":reason,"repairs":repairs})))
            .collect::<BTreeMap<_, _>>();
        Ok(
            json!({"base":inventory.base,"runtime":current,"max_files":max,
             "proposals_only":inventory.guidance.proposals_only,"provider_calls":0,
        "summary":{"commits":commits.len(),"any_eligible":any,
        "above_limit":above,"all_paths_fit":all,
             "eligible_sources":scope.values().filter(|v|**v=="eligible").count()},
             "paths":paths,"repairs":commits}),
        )
    }
}
