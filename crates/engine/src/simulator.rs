use crate::acceptance::sha as is_commit;
use crate::profile::valid_arglist;
use crate::{Bug, PROBE_BYTES_MAX, Plan, Repo, Runtime, atomic, bounded, git_command, process};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use symbiote_core::{Claim, FindingKind, Severity, Slice, Verdict};

const FILE: &str = "simulation.json";
const LEDGER_BYTES_MAX: usize = 64 * 1024;
const COUNT: u64 = 500;
const FIRST: u64 = 1000;
const MUTANT_FIRST: u64 = 0;
const MUTANT_COUNT: u64 = 200;
const MUTANTS_MAX: usize = 128;
const MUTATION_PERIOD: u64 = 5;
const ESCAPE_SHAS_MAX: usize = 64;
const TEMPLATE_BYTES_MAX: usize = 16 * 1024;
const MUTANT_DIFF_BYTES_MAX: usize = 1024 * 1024;
const APPLY_OUTPUT_BYTES_MAX: usize = 64 * 1024;
const APPLY_TIMEOUT_SECS: u64 = 30;
const _: () = {
    assert!(FIRST > MUTANT_FIRST);
    assert!(MUTANT_COUNT <= COUNT);
    assert!(MUTANT_FIRST + MUTANT_COUNT <= FIRST);
    assert!(MUTANTS_MAX * 43 < LEDGER_BYTES_MAX);
    assert!(TEMPLATE_BYTES_MAX < LEDGER_BYTES_MAX);
    assert!(TEMPLATE_BYTES_MAX <= PROBE_BYTES_MAX);
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Ledger {
    enabled: bool,
    next: u64,
    slices: u64,
    seeds: u64,
    escapes: u64,
    escapes_seen: u64,
    kills: u64,
    skipped: u64,
    head: String,
    failure: Option<Value>,
    mutants: Vec<String>,
    support_roots: Vec<String>,
    cursor: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<Runtime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    probe_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    escape_shas: Vec<String>,
}

impl Repo {
    fn simulates(&self) -> Result<bool> {
        Ok(self.state_dir.join(FILE).try_exists()?)
    }

    pub(crate) fn slice(&self) -> Result<Option<(Runtime, Slice)>> {
        if !self.simulates()? {
            return Ok(None);
        }
        let mut ledger = Ledger::load(self)?;
        let head = self.base()?.head;
        assert!(is_commit(&head));
        if !ledger.enabled || ledger.head == head {
            return Ok(None);
        }
        ledger.clear_resolved(self)?;
        ledger.head = head;
        (ledger.slices, ledger.skipped) = (ledger.slices + 1, ledger.skipped + 1);
        let is_mutated = ledger.slices.is_multiple_of(MUTATION_PERIOD);
        let mutant = ledger.cursor.checked_rem(ledger.mutants.len());
        let undone = mutant
            .filter(|_| is_mutated)
            .map(|at| ledger.mutants[at].clone());
        ledger.cursor = ledger.cursor.wrapping_add(usize::from(undone.is_some()));
        let (first, count) = if undone.is_some() {
            (MUTANT_FIRST, MUTANT_COUNT)
        } else {
            let first = FIRST.max(ledger.next);
            ledger.next = first + COUNT;
            (first, COUNT)
        };
        ensure!(first <= u32::MAX as u64 - count, "seed space exhausted");
        assert_eq!(undone.is_some(), first == MUTANT_FIRST);
        assert!((1..=COUNT).contains(&count));
        ledger.save(self)?;
        let slice = Slice {
            first,
            count,
            command: ledger.command,
            undone,
        };
        let runtime = ledger.runtime.unwrap_or(Runtime::DEFAULT_SIMULATOR);
        Ok(Some((runtime, slice)))
    }

    pub(crate) fn can_undo(&self, plan: &Plan, root: &Path, sha: &str) -> Result<bool> {
        ensure!(is_commit(sha), "invalid mutation");
        let (ledger, runtime) = (Ledger::load(self)?, plan.recipe.runtime);
        let inventory = self.discover_base(plan.base.clone(), Some(runtime))?;
        let scope = inventory.path_scope(runtime);
        let parent = format!("{sha}^");
        let files = self.git(&["diff", "--name-only", "--no-renames", "-z", &parent, sha])?;
        let is_test = |file: &str| {
            let name = file.rsplit('/').next();
            file.contains(".test.")
                || file.contains("_test.")
                || name.is_some_and(|name| name.starts_with("test_"))
        };
        let sources: Vec<&str> = files
            .split_terminator('\0')
            .filter(|file| !is_test(file) && !ledger.supports(file))
            .collect();
        let is_eligible = |file: &&str| scope.get(file) == Some(&"eligible");
        let is_known = !sources.is_empty() && sources.iter().all(is_eligible);
        assert_eq!(inventory.base, plan.base);
        assert!(sources.iter().all(|file| !ledger.supports(file)));
        Ok(is_known && revert(self, root, sha, &sources))
    }

    pub(crate) fn sliced(&self, plan: &Plan, slice: &Slice, verdict: &Verdict) -> Result<()> {
        assert!(slice.count > 0);
        assert_eq!(slice.undone.is_some(), slice.first < FIRST);
        if *verdict == Verdict::Skipped {
            return Ok(());
        }
        let mut ledger = Ledger::load(self)?;
        ledger.skipped = ledger.skipped.saturating_sub(1);
        match &slice.undone {
            Some(sha) => ledger.record_mutant(sha, verdict),
            None => ledger.record(self, plan, slice, verdict)?,
        }
        ledger.save(self)
    }

    pub fn record_simulation_mutant(&self, sha: &str) -> Result<()> {
        if !is_commit(sha) || !self.simulates()? {
            return Ok(());
        }
        let mut ledger = Ledger::load(self)?;
        let parent = format!("{sha}^");
        let files = self.git(&["diff", "--no-renames", "--name-only", "-z", &parent, sha])?;
        let mut files = files.split_terminator('\0');
        let is_covered = ledger.support_roots.is_empty() || files.any(|file| ledger.supports(file));
        if !is_covered || ledger.mutants.iter().any(|known| known == sha) {
            return Ok(());
        }
        ledger.mutants.push(sha.to_owned());
        let excess = ledger.mutants.len().saturating_sub(MUTANTS_MAX);
        ledger.mutants.drain(..excess);
        assert!(ledger.mutants.len() <= MUTANTS_MAX);
        assert_eq!(ledger.mutants.last().map(String::as_str), Some(sha));
        ledger.save(self)
    }
}

impl Ledger {
    fn load(repo: &Repo) -> Result<Self> {
        let file = repo.state_dir.join(FILE);
        ensure!(file.symlink_metadata()?.is_file(), "invalid seed ledger");
        let ledger: Self = serde_json::from_slice(&bounded(&file, LEDGER_BYTES_MAX)?)?;
        ledger.validate()?;
        assert!(ledger.escape_shas.len() <= ESCAPE_SHAS_MAX);
        Ok(ledger)
    }

    fn save(&self, repo: &Repo) -> Result<()> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() <= LEDGER_BYTES_MAX, "oversized seed ledger");
        atomic(&repo.state_dir, FILE, &bytes)
    }

    fn validate(&self) -> Result<()> {
        let command = self.command.as_deref();
        ensure!(
            command.is_none_or(valid_arglist),
            "invalid simulator command"
        );
        if let Some(text) = &self.probe_template {
            ensure!(
                !text.trim().is_empty() && text.len() <= TEMPLATE_BYTES_MAX && !text.contains('\0'),
                "invalid simulator probe template"
            );
        }
        ensure!(
            self.escape_shas.len() <= ESCAPE_SHAS_MAX,
            "invalid escape history"
        );
        ensure!(
            self.slices < u64::MAX && self.seeds <= u64::MAX - COUNT,
            "simulation counters exhausted"
        );
        ensure!(
            self.skipped <= u64::MAX - 2 && self.kills < u64::MAX && self.escapes < u64::MAX,
            "mutation counters exhausted"
        );
        Ok(())
    }

    fn supports(&self, file: &str) -> bool {
        assert!(!file.is_empty());
        let mut roots = self.support_roots.iter();
        roots.any(|root| root.ends_with('/') && file.starts_with(root))
    }

    fn clear_resolved(&mut self, repo: &Repo) -> Result<()> {
        let Some(failure) = self.failure.as_ref().filter(|f| f["failed"].is_u64()) else {
            return Ok(());
        };
        let bug = failure["bug"].as_u64();
        assert!(bug != Some(0));
        if !bug.map_or(Ok(false), |bug| repo.is_open(bug))? {
            self.failure = None;
        }
        assert!(self.failure.is_none() || bug.is_some());
        Ok(())
    }

    fn record_mutant(&mut self, sha: &str, verdict: &Verdict) {
        assert!(is_commit(sha));
        match verdict {
            Verdict::Skipped => {}
            Verdict::Failed { .. } => self.kills += 1,
            Verdict::Passed => {
                self.escapes += 1;
                if !self.escape_shas.iter().any(|known| known == sha) {
                    self.escape_shas.push(sha.to_owned());
                    let excess = self.escape_shas.len().saturating_sub(ESCAPE_SHAS_MAX);
                    self.escape_shas.drain(..excess);
                }
            }
        }
        assert!(self.escape_shas.len() <= ESCAPE_SHAS_MAX);
        assert!(self.escape_shas.len() as u64 <= self.escapes);
    }

    fn record(&mut self, repo: &Repo, plan: &Plan, slice: &Slice, verdict: &Verdict) -> Result<()> {
        assert!(slice.undone.is_none());
        assert!(slice.first >= FIRST);
        self.seeds += match verdict {
            Verdict::Skipped => 0,
            Verdict::Passed => slice.count,
            Verdict::Failed { seed, .. } => seed + 1 - slice.first,
        };
        self.failure = None;
        if let Verdict::Failed { seed, steps } = *verdict {
            assert!((slice.first..slice.first + slice.count).contains(&seed));
            let bug = self.bug(plan, seed, steps);
            let bug = bug.map(|bug| repo.add_row(&bug.draft())).transpose()?;
            self.failure = Some(json!({"failed":seed,"steps":steps,"bug":bug}));
        }
        Ok(())
    }

    fn bug(&self, plan: &Plan, seed: u64, steps: u64) -> Option<Bug> {
        let template = self.probe_template.as_ref()?;
        let probe = template
            .replace("{seed}", &seed.to_string())
            .replace("{steps}", &steps.to_string());
        let target = self.target.as_ref();
        let target = target.filter(|path| plan.editable.contains_key(*path));
        let said = format!("Deterministic simulation failed on seed {seed} within {steps} steps");
        assert!(steps > 0);
        assert!(plan.editable.contains_key(&plan.target));
        (probe.len() <= PROBE_BYTES_MAX).then(|| Bug {
            target: Some(target.unwrap_or(&plan.target).clone()),
            runtime: Some(plan.recipe.runtime),
            claim: Some(Claim {
                title: format!("Simulator seed {seed} fails within {steps} steps"),
                probe,
                kind: Some(FindingKind::Bug),
                severity: Some(Severity::High),
                claim: Some(said),
                ..Claim::default()
            }),
            ..Bug::default()
        })
    }
}

pub(crate) fn revert(repo: &Repo, root: &Path, sha: &str, sources: &[&str]) -> bool {
    assert!(is_commit(sha));
    assert!(!sources.is_empty());
    let parent = format!("{sha}^");
    let options = ["--no-textconv", "--no-ext-diff", "--no-renames", "--binary"];
    let args = [&["diff"], &options[..], &[&parent, sha, "--"], sources].concat();
    repo.bytes(&args, vec![], MUTANT_DIFF_BYTES_MAX)
        .ok()
        .filter(|patch| !patch.is_empty())
        .is_some_and(|patch| {
            let mut git = git_command(root);
            let apply = git.args(["apply", "--reverse", "--whitespace=nowarn", "-"]);
            process::run(apply, patch, APPLY_OUTPUT_BYTES_MAX, APPLY_TIMEOUT_SECS).is_ok()
        })
}
