use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;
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
        serde_json::from_value(serde_json::Value::String(s.into()))
            .map_err(|_| "choose bun, node, python, rust, go, zig or custom".into())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub runtime: Runtime,
    pub manifest: String,
    pub sources: usize,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pub guidance: Option<crate::Guidance>,
    pub runtime: Option<Runtime>,
    setup: Option<Vec<Vec<String>>>,
    checks: Option<Vec<Vec<String>>>,
    extensions: Option<Vec<String>>,
    probe_suffix: Option<String>,
    probe_command: Option<Vec<String>>,
    probe_format: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Recipe {
    pub runtime: Runtime,
    pub setup: Vec<Vec<String>>,
    pub checks: Vec<Vec<String>>,
    pub probe_path: String,
    pub probe_command: Vec<String>,
    pub probe_format: Option<String>,
    pub package: Option<String>,
}

fn argv(s: &str) -> Vec<String> {
    s.split_ascii_whitespace().map(str::to_string).collect()
}

fn valid_arglist(args: &[String]) -> bool {
    (1..=64).contains(&args.len())
        && args
            .iter()
            .all(|arg| !arg.is_empty() && arg.len() <= 1024 && !arg.contains('\0'))
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        if let Some(policy) = &self.guidance {
            policy.validate()?;
        }
        if let Some(setup) = &self.setup {
            ensure!(
                setup.len() <= 6 && setup.iter().all(|a| valid_arglist(a)),
                "invalid setup argument lists"
            );
        }
        if let Some(checks) = &self.checks {
            ensure!(
                (1..=8).contains(&checks.len()) && checks.iter().all(|a| valid_arglist(a)),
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
        let Some((_, ext)) = file.rsplit_once('.') else {
            return false;
        };
        let name = file.rsplit('/').next().unwrap_or(file);
        match runtime {
            Runtime::Bun => {
                matches!(
                    ext,
                    "ts" | "tsx" | "js" | "jsx" | "mjs" | "mts" | "cjs" | "cts"
                ) && (file.contains(".test.") || file.contains(".spec."))
            }
            Runtime::Node => {
                matches!(ext, "ts" | "js" | "mjs" | "mts" | "cjs" | "cts")
                    && (file.contains(".test.") || file.contains(".spec."))
            }
            Runtime::Python => {
                ext == "py"
                    && (name.starts_with("test_")
                        || name.ends_with("_test.py")
                        || file.starts_with("tests/")
                        || file.contains("/tests/"))
            }
            Runtime::Go => ext == "go" && name.ends_with("_test.go"),
            Runtime::Rust => {
                ext == "rs"
                    && (name == "tests.rs"
                        || file.starts_with("tests/")
                        || file.contains("/tests/"))
            }
            Runtime::Zig => {
                ext == "zig"
                    && (matches!(name, "test.zig" | "tests.zig") || name.ends_with("_test.zig"))
            }
            Runtime::Custom => false,
        }
    }

    pub fn accepts(&self, runtime: Runtime, file: &str) -> bool {
        let Some((_, ext)) = file.rsplit_once('.') else {
            return false;
        };
        let name = file.rsplit('/').next().unwrap_or(file);
        match runtime {
            Runtime::Bun => matches!(
                ext,
                "ts" | "tsx" | "js" | "jsx" | "mjs" | "mts" | "cjs" | "cts"
            ),
            Runtime::Node => matches!(ext, "ts" | "js" | "mjs" | "mts" | "cjs" | "cts"),
            Runtime::Python => {
                ext == "py"
                    && !name.starts_with("test_")
                    && !name.ends_with("_test.py")
                    && !matches!(name, "setup.py" | "conftest.py" | "__init__.py")
            }
            Runtime::Go => ext == "go" && !name.ends_with("_test.go"),
            Runtime::Rust => ext == "rs" && !matches!(name, "build.rs" | "tests.rs"),
            Runtime::Zig => ext == "zig" && !matches!(name, "build.zig" | "test.zig" | "tests.zig"),
            Runtime::Custom => self
                .extensions
                .as_ref()
                .is_some_and(|xs| xs.iter().any(|x| x == ext)),
        }
    }

    pub fn recipe(
        &self,
        rt: Runtime,
        target: &str,
        package: &serde_json::Value,
        paths: &[&str],
    ) -> Result<Recipe> {
        let has = |file: &str| paths.contains(&file);
        let (stem, ext) = target.rsplit_once('.').context("source extension")?;
        let mut recipe = Recipe {
            runtime: rt,
            setup: vec![],
            checks: vec![],
            probe_path: String::new(),
            probe_command: vec![],
            probe_format: self.probe_format.clone(),
            package: None,
        };
        let cmd = match rt {
            Runtime::Bun | Runtime::Node => {
                recipe.javascript(package, paths)?;
                if rt == Runtime::Bun {
                    recipe.probe_path = format!("{stem}.symbiote.test.ts");
                    argv("bun test {probe}")
                } else {
                    let suffix = if matches!(ext, "ts" | "mts" | "cts") {
                        "mts"
                    } else {
                        "mjs"
                    };
                    recipe.probe_path = format!("{stem}.symbiote.test.{suffix}");
                    argv("node --test --test-reporter=tap {probe}")
                }
            }
            Runtime::Rust => {
                let manifest = Path::new(target)
                    .ancestors()
                    .skip(1)
                    .map(|d| d.join("Cargo.toml"))
                    .find(|p| has(p.to_str().unwrap_or("")))
                    .context("missing Cargo.toml")?;
                let parent = manifest.parent().context("missing crate root")?;
                recipe.probe_path = parent
                    .join("tests/symbiote_probe.rs")
                    .to_string_lossy()
                    .into_owned();
                recipe.package = Some(manifest.to_string_lossy().into_owned());
                let mut cmd = argv("cargo test --quiet");
                if has("Cargo.lock") {
                    cmd.push("--locked".into());
                }
                let mut suite = cmd.clone();
                suite.push("--workspace".into());
                recipe.checks.push(suite);
                cmd.extend([
                    "--manifest-path".into(),
                    manifest.to_string_lossy().into_owned(),
                ]);
                cmd.extend(argv(
                    "--test symbiote_probe -- --exact symbiote_probe --nocapture",
                ));
                cmd
            }
            Runtime::Go => {
                recipe.probe_path = format!("{stem}_symbiote_test.go");
                recipe.checks.push(argv("go test -count=1 ./..."));
                let mut cmd = argv("go test -count=1 -v -run ^TestSymbiote$");
                cmd.push(
                    target
                        .rsplit_once('/')
                        .map_or_else(|| ".".into(), |(d, _)| format!("./{d}")),
                );
                cmd
            }
            Runtime::Python => {
                recipe.python(paths);
                recipe.probe_path = format!("{stem}.symbiote.py");
                argv("python3 {probe}")
            }
            Runtime::Zig => {
                recipe.probe_path = format!("{stem}.symbiote.zig");
                recipe.checks.push(if has("build.zig") {
                    argv("zig build test")
                } else {
                    let entry = ["src/root.zig", "src/main.zig", "root.zig", "main.zig"]
                        .into_iter()
                        .find(|p| has(p))
                        .unwrap_or(target);
                    vec!["zig".into(), "test".into(), format!("./{entry}")]
                });
                argv("zig test {probe} --test-filter symbiote_probe")
            }
            Runtime::Custom => {
                recipe.probe_path = format!(
                    "{stem}{}",
                    self.probe_suffix
                        .as_deref()
                        .context("missing custom suffix")?
                );
                self.probe_command
                    .clone()
                    .context("missing custom command")?
            }
        };
        if let Some(value) = &self.setup {
            recipe.setup.clone_from(value);
        }
        if let Some(value) = &self.checks {
            recipe.checks.clone_from(value);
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
        Ok(recipe)
    }
}

impl Recipe {
    fn javascript(&mut self, package: &serde_json::Value, paths: &[&str]) -> Result<()> {
        let has = |name| paths.contains(&name);
        let scripts = &package["scripts"];
        let manager = if self.runtime == Runtime::Bun {
            if has("bun.lock") || has("bun.lockb") {
                self.setup.push(argv("bun install --frozen-lockfile"));
            }
            "bun"
        } else if has("pnpm-lock.yaml") {
            self.setup
                .push(argv("corepack pnpm install --frozen-lockfile"));
            "corepack pnpm"
        } else if has("yarn.lock") {
            self.setup
                .push(argv("corepack yarn install --frozen-lockfile"));
            "corepack yarn"
        } else {
            if has("package-lock.json") || has("npm-shrinkwrap.json") {
                self.setup.push(argv("npm ci --no-audit --no-fund"));
            }
            "npm"
        };
        if self.setup.is_empty()
            && ["dependencies", "devDependencies", "optionalDependencies"]
                .iter()
                .any(|k| package[k].as_object().is_some_and(|o| !o.is_empty()))
        {
            self.setup.push(argv(&format!("{manager} install")));
        }
        if scripts["typecheck"].is_string() {
            self.checks.push(argv(&format!("{manager} run typecheck")));
        }
        if scripts["test"].is_string() {
            self.checks.push(argv(&format!("{manager} run test")));
        } else if self.runtime == Runtime::Bun {
            self.checks.push(argv("bun test"));
        } else {
            self.checks.push(argv("node --test"));
        }
        Ok(())
    }

    fn python(&mut self, paths: &[&str]) {
        let has = |name| paths.contains(&name);
        let has_tests = paths.iter().any(|p| {
            p.ends_with(".py")
                && (p.rsplit('/').next().is_some_and(|s| s.starts_with("test_"))
                    || p.ends_with("_test.py")
                    || p.starts_with("tests/"))
        });
        if has("uv.lock") {
            self.setup.push(argv("uv sync --frozen"));
        } else {
            if has("requirements.txt") {
                self.setup
                    .push(argv("python3 -m pip install -r requirements.txt"));
            } else if has("pyproject.toml") || has("setup.py") {
                self.setup.push(argv("python3 -m pip install ."));
            }
            if has("requirements-dev.txt") {
                self.setup
                    .push(argv("python3 -m pip install -r requirements-dev.txt"));
            }
            if has_tests {
                self.setup.push(argv("python3 -m pip install pytest"));
            }
        }
        self.checks.push(if has_tests {
            argv("python3 -m pytest -q")
        } else {
            argv("python3 -m compileall -q -x /[.](venv|git)/ .")
        });
    }
}
