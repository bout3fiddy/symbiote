use crate::acceptance::sha as is_commit;
use crate::{
    PROBE_BYTES_MAX, Plan, Repo, Runtime, SimClaim, State, atomic, bounded, git_command, process,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use symbiote_core::{Claim, FindingKind, Severity};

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
const COMMAND_ARGUMENTS_MAX: usize = 32;
const ARGUMENT_BYTES_MAX: usize = 1024;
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

pub struct Slice<'a> {
    pub root: &'a Path,
    pub plan: &'a Plan,
    pub command: Vec<String>,
    pub first: u64,
    pub count: u64,
    pub is_mutant: bool,
}

pub enum Verdict {
    Passed,
    Failed { seed: u64, steps: u64 },
    Skipped,
}

impl Repo {
    pub fn simulates(&self) -> Result<bool> {
        Ok(self.state_dir.join(FILE).try_exists()?)
    }

    pub fn simulate(
        &self,
        is_resting: bool,
        run: impl FnOnce(&Slice<'_>) -> Result<Verdict>,
    ) -> Result<bool> {
        if !self.simulates()? {
            return Ok(false);
        }
        let _guard = self.lock()?;
        let mut ledger = Ledger::load(self)?;
        let mut state = self.state()?;
        let is_busy = state.suspended.is_some()
            || state.deliveries().next().is_some()
            || !state.jobs.is_empty()
            || state.active.is_some();
        if !ledger.enabled || is_busy {
            return Ok(false);
        }
        let runtime = ledger.runtime.unwrap_or(Runtime::DEFAULT_SIMULATOR);
        let inventory = self.discover(Some(runtime))?;
        ledger.clear_resolved(&state, runtime);
        if ledger.head == inventory.base.head && (ledger.failure.is_some() || !is_resting) {
            return Ok(false);
        }
        let scope = inventory.path_scope(runtime);
        let eligible = scope.into_iter().filter(|(_, scope)| *scope == "eligible");
        let eligible: BTreeSet<_> = eligible.map(|(path, _)| path.to_owned()).collect();
        let plan = self.plan(inventory, runtime, &state.revision, state.cursor)?;
        assert_eq!(plan.recipe.runtime, runtime);
        let snapshot = self.snapshot(&plan)?;
        let root = snapshot.path();
        let command = runtime.seed_command(root, ledger.command.as_deref())?;
        let mutant = ledger.mutant(self, root, &eligible)?;
        let (first, count) = if mutant.is_some() {
            (MUTANT_FIRST, MUTANT_COUNT)
        } else {
            (FIRST.max(ledger.next), COUNT)
        };
        ensure!(first <= u32::MAX as u64 - count, "seed space exhausted");
        let slice = Slice {
            root,
            plan: &plan,
            command,
            first,
            count,
            is_mutant: mutant.is_some(),
        };
        assert_eq!(slice.is_mutant, first == MUTANT_FIRST);
        assert!(slice.command.len() <= COMMAND_ARGUMENTS_MAX);
        assert!(state.jobs.is_empty() && state.active.is_none());
        let verdict = run(&slice);
        ledger.head.clone_from(&plan.base.head);
        let recorded = match mutant {
            Some(sha) => {
                ledger.record_mutant(&sha, verdict);
                Ok(())
            }
            None => ledger.record(self, &mut state, &slice, verdict),
        };
        ledger.slices += u64::from(recorded.is_ok());
        ledger.save(self)?;
        recorded.map(|()| true)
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
        if let Some(command) = &self.command {
            ensure!(
                (1..=COMMAND_ARGUMENTS_MAX).contains(&command.len())
                    && command.iter().all(|a| !a.is_empty()
                        && a.len() <= ARGUMENT_BYTES_MAX
                        && !a.chars().any(char::is_control)),
                "invalid simulator command"
            );
        }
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

    fn clear_resolved(&mut self, state: &State, runtime: Runtime) {
        if let Some(failed) = self.failure.as_ref().and_then(|v| v["failed"].as_u64())
            && !state
                .sim_claims
                .iter()
                .any(|claim| claim.seed == failed && claim.runtime == runtime)
            && self.next > failed
        {
            self.failure = None;
        }
    }

    fn mutant(
        &mut self,
        repo: &Repo,
        root: &Path,
        eligible: &BTreeSet<String>,
    ) -> Result<Option<String>> {
        if self.mutants.is_empty() || !(self.slices + 1).is_multiple_of(MUTATION_PERIOD) {
            return Ok(None);
        }
        let sha = self.mutants[self.cursor % self.mutants.len()].clone();
        ensure!(is_commit(&sha), "invalid mutation");
        self.cursor = self.cursor.wrapping_add(1);
        let parent = format!("{sha}^");
        let files = repo.git(&["diff", "--name-only", "--no-renames", "-z", &parent, &sha])?;
        let is_test = |file: &str| {
            let name = file.rsplit('/').next();
            file.contains(".test.")
                || file.contains("_test.")
                || name.is_some_and(|name| name.starts_with("test_"))
        };
        let sources: Vec<&str> = files
            .split_terminator('\0')
            .filter(|file| !is_test(file) && !self.supports(file))
            .collect();
        let is_known = !sources.is_empty() && sources.iter().all(|file| eligible.contains(*file));
        if !is_known || !revert(repo, root, &sha, &sources) {
            self.skipped += 1;
            return Ok(None);
        }
        assert!(self.mutants.contains(&sha));
        assert!(sources.iter().all(|file| !self.supports(file)));
        Ok(Some(sha))
    }

    fn record_mutant(&mut self, sha: &str, verdict: Result<Verdict>) {
        assert!(is_commit(sha));
        assert!(self.mutants.iter().any(|known| known == sha));
        match verdict {
            Err(_) | Ok(Verdict::Skipped) => self.skipped += 1,
            Ok(Verdict::Failed { .. }) => self.kills += 1,
            Ok(Verdict::Passed) => {
                self.escapes += 1;
                if !self.escape_shas.iter().any(|known| known == sha) {
                    self.escape_shas.push(sha.to_owned());
                    let excess = self.escape_shas.len().saturating_sub(ESCAPE_SHAS_MAX);
                    self.escape_shas.drain(..excess);
                }
            }
        }
        assert!(self.escape_shas.len() <= ESCAPE_SHAS_MAX);
    }

    fn record(
        &mut self,
        repo: &Repo,
        state: &mut State,
        slice: &Slice<'_>,
        verdict: Result<Verdict>,
    ) -> Result<()> {
        assert!(!slice.is_mutant);
        assert!(slice.first >= FIRST);
        let first = slice.first;
        let failed = match verdict {
            Err(error) => {
                self.failure = Some(json!({"error":"unconfirmed_simulation","first":first}));
                return Err(error);
            }
            Ok(Verdict::Skipped) => {
                self.skipped += 1;
                return Ok(());
            }
            Ok(Verdict::Passed) => None,
            Ok(Verdict::Failed { seed, steps }) => Some((seed, steps)),
        };
        let next = failed.map_or(first + slice.count, |(seed, _)| seed + 1);
        assert!(next > first && next <= first + slice.count);
        assert!(next > self.next);
        self.seeds += next - first;
        self.next = next;
        self.failure = failed.map(|(seed, steps)| json!({"failed":seed,"steps":steps}));
        if let Some((seed, steps)) = failed
            && let Some(claim) = self.claim(slice.plan, seed, steps)
        {
            state.push_sim_claim(claim);
            repo.save(state)?;
        }
        Ok(())
    }

    fn claim(&self, plan: &Plan, seed: u64, steps: u64) -> Option<SimClaim> {
        let template = self.probe_template.as_ref()?;
        let probe = template
            .replace("{seed}", &seed.to_string())
            .replace("{steps}", &steps.to_string());
        let target = self.target.as_ref();
        let target = target.filter(|path| plan.editable.contains_key(*path));
        let said = format!("Deterministic simulation failed on seed {seed} within {steps} steps");
        assert!(steps > 0);
        assert!(plan.editable.contains_key(&plan.target));
        (probe.len() <= PROBE_BYTES_MAX).then(|| SimClaim {
            seed,
            steps,
            runtime: plan.recipe.runtime,
            target: target.unwrap_or(&plan.target).clone(),
            claim: Claim {
                title: format!("Simulator seed {seed} fails within {steps} steps"),
                probe,
                existing: None,
                kind: Some(FindingKind::Bug),
                severity: Some(Severity::High),
                claim: Some(said),
                evidence: None,
            },
            finder: None,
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
