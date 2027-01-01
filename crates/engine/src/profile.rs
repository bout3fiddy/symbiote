use crate::TITLE_BYTES_MAX;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

mod custom;
mod factory;
mod go;
mod javascript;
mod overruled;
mod paths;
mod python;
mod rust;
mod seeds;
mod verdict;
mod zig;

pub use overruled::{Overruled, keeps_tests, test_text};
pub use verdict::Probe;

pub(crate) use factory::choices;
use factory::{Profile, Project};
pub(crate) use paths::own_test;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Bun,
    Node,
    Python,
    Rust,
    Go,
    Zig,
    Custom,
}

impl FromStr for Runtime {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|r| r.name() == s)
            .ok_or_else(|| {
                format!(
                    "choose a runtime from {}",
                    Self::ALL.map(Self::name).join(", ")
                )
            })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub runtime: Runtime,
    pub manifest: String,
    pub sources: usize,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    #[serde(skip)]
    pytest: python::Pytest,
    pub guidance: Option<crate::Guidance>,
    pub runtime: Option<Runtime>,
    setup: Option<Vec<Vec<String>>>,
    pub checks: Option<Vec<Vec<String>>>,
    extensions: Option<Vec<String>>,
    probe_suffix: Option<String>,
    probe_command: Option<Vec<String>>,
    probe_format: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Recipe {
    #[serde(skip)]
    pytest: python::Pytest,
    pub runtime: Runtime,
    pub setup: Vec<Vec<String>>,
    #[serde(skip)]
    pub build: Vec<Vec<String>>,
    pub checks: Vec<Vec<String>>,
    pub probe_checks: Vec<Vec<String>>,
    pub probe_path: String,
    pub probe_command: Vec<String>,
    pub probe_format: Option<String>,
    pub package: Option<String>,
    #[serde(skip)]
    pub is_patient: bool,
}

impl Recipe {
    pub fn shadow_digest(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        let pytest = self.pytest.digest_value()?;
        let payload = serde_json::to_vec(&(self, &self.build, self.is_patient, pytest))?;
        assert!(!payload.is_empty());
        let hash = format!("{:x}", Sha256::digest(&payload));
        assert_eq!(hash.len(), 64);
        Ok(hash)
    }

    pub fn pytest_bytes(&self) -> usize {
        let bytes = self.pytest.estimated_bytes();
        assert!(bytes == 0 || bytes >= 64);
        assert_eq!(bytes > 0, self.pytest.is_present());
        bytes
    }
}

const SETUP_COMMANDS_MAX: usize = 6;
const CHECK_COMMANDS_MAX: usize = 8;
const ARGUMENTS_MAX: usize = 64;
const ARGUMENT_BYTES_MAX: usize = 1024;

pub(crate) fn argv(s: &str) -> Vec<String> {
    let args: Vec<_> = s.split_ascii_whitespace().map(str::to_string).collect();
    assert!(valid_arglist(&args), "invalid built-in command");
    args
}

fn pattern(title: &str) -> String {
    let mut pattern = String::new();
    for ch in title.chars() {
        if r"\.+*?()|[]{}^$".contains(ch) {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    assert!(pattern.len() >= title.len());
    assert!(pattern.len() <= 2 * TITLE_BYTES_MAX);
    pattern
}

pub(crate) fn valid_arglist(args: &[String]) -> bool {
    (1..=ARGUMENTS_MAX).contains(&args.len())
        && args
            .iter()
            .all(|arg| !arg.is_empty() && arg.len() <= ARGUMENT_BYTES_MAX && !arg.contains('\0'))
}

impl Config {
    pub(crate) fn file_rules(&self, g: &crate::Guidance) -> Result<String> {
        use sha2::{Digest, Sha256};
        assert!(g.max_files > 0);
        assert!(self.extensions.is_none() || self.runtime == Some(Runtime::Custom));
        let paths = (&g.include, &g.references, &g.exclude, &g.hardening_paths);
        let scope = (self.runtime, &self.extensions, paths);
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&scope)?)))
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(policy) = &self.guidance {
            policy.validate()?;
            let is_plain =
                policy.after.is_empty() && policy.idle.is_none() && policy.starts.is_empty();
            ensure!(is_plain, "after, idle and starts need a stored policy");
        }
        if let Some(setup) = &self.setup {
            ensure!(
                setup.len() <= SETUP_COMMANDS_MAX && setup.iter().all(|a| valid_arglist(a)),
                "invalid setup argument lists"
            );
        }
        if let Some(checks) = &self.checks {
            ensure!(
                (1..=CHECK_COMMANDS_MAX).contains(&checks.len())
                    && checks.iter().all(|a| valid_arglist(a)),
                "invalid check argument lists"
            );
        }
        if self.runtime == Some(Runtime::Custom) {
            ensure!(self.checks.is_some(), "custom requires checks");
            let valid = |s: &str| {
                !s.is_empty()
                    && s.len() <= 48
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            };
            ensure!(
                self.extensions
                    .as_ref()
                    .is_some_and(|exts| (1..=32).contains(&exts.len())
                        && exts.iter().all(|s| valid(s) && !s.starts_with('.'))),
                "custom requires file extensions"
            );
            ensure!(
                self.probe_suffix
                    .as_ref()
                    .is_some_and(|s| valid(s) && s.starts_with('.')),
                "invalid probe_suffix"
            );
            ensure!(
                self.probe_command
                    .as_ref()
                    .is_some_and(|a| valid_arglist(a) && a.iter().skip(1).any(|s| s == "{probe}")),
                "custom requires a probe_command with a {{probe}} argument"
            );
            ensure!(
                self.probe_format
                    .as_ref()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 2048),
                "custom requires probe_format"
            );
        } else {
            ensure!(
                self.probe_command.is_none()
                    && self.probe_suffix.is_none()
                    && self.probe_format.is_none()
                    && self.extensions.is_none(),
                "extra probe fields require custom runtime"
            );
        }
        Ok(())
    }

    pub fn is_test(&self, runtime: Runtime, file: &str) -> bool {
        self.pytest.is_test(runtime, file)
    }

    pub fn accepts(&self, runtime: Runtime, file: &str) -> bool {
        let Some((_, ext)) = file.rsplit_once('.') else {
            return false;
        };
        let profile = runtime.profile();
        let name = file.rsplit('/').next().unwrap_or(file);
        let supported = if profile.extensions.is_empty() {
            self.extensions
                .as_ref()
                .is_some_and(|xs| xs.iter().any(|x| x == ext))
        } else {
            profile.extensions.contains(&ext)
        };
        supported && !profile.ignored.contains(&name) && !self.is_test(runtime, file)
    }

    pub fn recipe(
        &self,
        rt: Runtime,
        target: &str,
        package: &serde_json::Value,
        paths: &[&str],
    ) -> Result<Recipe> {
        let (stem, ext) = target.rsplit_once('.').context("source extension")?;
        ensure!(self.accepts(rt, target), "invalid source target");
        let project = Project {
            config: self,
            target,
            stem,
            ext,
            package,
            paths,
        };
        let mut recipe = Recipe {
            pytest: self.pytest.clone(),
            runtime: rt,
            setup: vec![],
            build: vec![],
            checks: vec![],
            probe_checks: vec![],
            probe_path: String::new(),
            probe_command: vec![],
            probe_format: self.probe_format.clone(),
            package: None,
            is_patient: false,
        };
        let cmd = (rt.profile().prepare)(&mut recipe, &project)?;
        if let Some(value) = &self.setup {
            recipe.setup.clone_from(value);
        }
        if let Some(value) = &self.checks {
            recipe.checks.clone_from(value);
            recipe.probe_checks.clear();
        }
        ensure!(!recipe.checks.is_empty(), "no verification command");
        recipe.probe_command = cmd
            .into_iter()
            .map(|s| {
                if s == "{probe}" {
                    format!("./{}", recipe.probe_path)
                } else {
                    s
                }
            })
            .collect();
        ensure!(
            valid_arglist(&recipe.probe_command),
            "invalid probe command"
        );
        ensure!(
            recipe.checks.iter().all(|args| valid_arglist(args)),
            "invalid command"
        );
        ensure!(recipe.probe_path != target, "probe would overwrite target");
        assert!(recipe.probe_path.starts_with(stem) || recipe.package.is_some());
        assert!(!recipe.is_test(target));
        recipe.assert_ready(rt);
        Ok(recipe)
    }
}

impl Recipe {
    pub fn is_test(&self, path: &str) -> bool {
        self.pytest.is_test(self.runtime, path)
    }

    pub fn patient(&self) -> Self {
        let mut patient = self.clone();
        patient.is_patient = true;
        let checks = patient.checks.iter().cloned();
        patient.checks = checks.map(|command| patient.timed(command)).collect();
        assert_eq!(patient.checks.len(), self.checks.len());
        assert_eq!(patient.runtime, self.runtime);
        patient
    }

    fn assert_ready(&self, runtime: Runtime) {
        assert_eq!(self.runtime, runtime);
        assert!(!self.probe_path.is_empty());
        assert_eq!(self.package.is_some(), runtime == Runtime::Rust);
        assert!((1..=ARGUMENTS_MAX).contains(&self.probe_command.len()));
        assert!(self.probe_command.iter().all(|arg| arg != "{probe}"));
        assert!(self.setup.len() <= SETUP_COMMANDS_MAX);
        assert!(!self.checks.is_empty());
        assert!(Path::new(&self.probe_path).is_relative());
        assert!(self.setup.iter().all(|args| !args.is_empty()));
        assert!(self.checks.len() <= CHECK_COMMANDS_MAX);
        assert!(self.checks.iter().all(|args| !args.is_empty()));
        assert!(self.probe_checks.len() <= CHECK_COMMANDS_MAX);
        if !matches!(runtime, Runtime::Rust | Runtime::Go) {
            assert!(
                self.probe_command
                    .iter()
                    .any(|arg| { arg.strip_prefix("./") == Some(self.probe_path.as_str()) })
            );
        }
    }

    pub(crate) fn rename_probe(&mut self, path: String) {
        assert!(!path.is_empty());
        assert!(Path::new(&path).is_relative());
        let known = format!("./{}", self.probe_path);
        for arg in self.probe_command.iter_mut().filter(|arg| **arg == known) {
            *arg = format!("./{path}");
        }
        self.probe_path = path;
        self.assert_ready(self.runtime);
    }

    pub fn test_command(&self, path: &str, title: Option<&str>) -> Option<Vec<String>> {
        if !self.is_test(path) || path.split('/').any(|p| matches!(p, "" | "." | "..")) {
            return None;
        }
        if path.chars().any(char::is_control)
            || title.is_some_and(|s| {
                s.is_empty()
                    || s.len() > TITLE_BYTES_MAX
                    || s.starts_with('-')
                    || s.chars().any(char::is_control)
            })
        {
            return None;
        }
        let is_pytest = |arg: &String| arg == "pytest";
        if title.is_some()
            && self.runtime == Runtime::Python
            && !self.checks.iter().flatten().any(is_pytest)
        {
            return None;
        }
        let build = self.runtime.profile().test_command?;
        let command = self.timed(build(self, path, title));
        assert!(command.len() >= 2);
        assert!(command.len() <= ARGUMENTS_MAX);
        assert!(!command[0].is_empty());
        valid_arglist(&command).then_some(command)
    }
}
