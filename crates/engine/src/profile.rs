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

const SETUP_COMMANDS_MAX: usize = 6;
const CHECK_COMMANDS_MAX: usize = 8;
const ARGUMENTS_MAX: usize = 64;
const ARGUMENT_BYTES_MAX: usize = 1024;

fn argv(s: &str) -> Vec<String> {
    let args: Vec<_> = s.split_ascii_whitespace().map(str::to_string).collect();
    assert!(valid_arglist(&args), "invalid built-in command");
    args
}

fn valid_arglist(args: &[String]) -> bool {
    (1..=ARGUMENTS_MAX).contains(&args.len())
        && args
            .iter()
            .all(|arg| !arg.is_empty() && arg.len() <= ARGUMENT_BYTES_MAX && !arg.contains('\0'))
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        if let Some(policy) = &self.guidance {
            policy.validate()?;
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
            Runtime::Bun | Runtime::Node => recipe.javascript_probe(package, paths, stem, ext)?,
            Runtime::Rust => recipe.rust_probe(target, paths)?,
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
            Runtime::Zig => recipe.zig_probe(stem, target, paths),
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
        recipe.assert_ready(rt);
        Ok(recipe)
    }
}

impl Recipe {
    fn assert_ready(&self, runtime: Runtime) {
        assert_eq!(self.runtime, runtime);
        assert!(!self.probe_path.is_empty());
        assert_eq!(self.package.is_some(), runtime == Runtime::Rust);
        assert!((1..=ARGUMENTS_MAX).contains(&self.probe_command.len()));
        assert!(self.probe_command.iter().all(|arg| arg != "{probe}"));
        assert!(self.setup.len() <= SETUP_COMMANDS_MAX);
        assert!(self.setup.iter().all(|args| !args.is_empty()));
        assert!(self.checks.len() <= CHECK_COMMANDS_MAX);
        assert!(self.checks.iter().all(|args| !args.is_empty()));
        if !matches!(runtime, Runtime::Rust | Runtime::Go) {
            assert!(
                self.probe_command
                    .iter()
                    .any(|arg| { arg.strip_prefix("./") == Some(self.probe_path.as_str()) })
            );
        }
    }

    fn javascript_probe(
        &mut self,
        package: &serde_json::Value,
        paths: &[&str],
        stem: &str,
        ext: &str,
    ) -> Result<Vec<String>> {
        assert!(matches!(self.runtime, Runtime::Bun | Runtime::Node));
        self.javascript(package, paths)?;
        let cmd = if self.runtime == Runtime::Bun {
            self.probe_path = format!("{stem}.symbiote.test.ts");
            argv("bun test {probe}")
        } else {
            let suffix = if matches!(ext, "ts" | "mts" | "cts") {
                "mts"
            } else {
                "mjs"
            };
            self.probe_path = format!("{stem}.symbiote.test.{suffix}");
            argv("node --test --test-reporter=tap {probe}")
        };
        assert!(cmd.iter().any(|arg| arg == "{probe}"));
        Ok(cmd)
    }

    fn rust_probe(&mut self, target: &str, paths: &[&str]) -> Result<Vec<String>> {
        assert_eq!(self.runtime, Runtime::Rust);
        let has = |file: &str| paths.contains(&file);
        let manifest = Path::new(target)
            .ancestors()
            .skip(1)
            .map(|d| d.join("Cargo.toml"))
            .find(|p| has(p.to_str().unwrap_or("")))
            .context("missing Cargo.toml")?;
        let parent = manifest.parent().context("missing crate root")?;
        self.probe_path = parent
            .join("tests/symbiote_probe.rs")
            .to_string_lossy()
            .into_owned();
        self.package = Some(manifest.to_string_lossy().into_owned());
        let mut cmd = argv("cargo test --quiet");
        if has("Cargo.lock") {
            cmd.push("--locked".into());
        }
        let mut suite = cmd.clone();
        suite.push("--workspace".into());
        self.checks.push(suite);
        cmd.extend([
            "--manifest-path".into(),
            manifest.to_string_lossy().into_owned(),
        ]);
        cmd.extend(argv(
            "--test symbiote_probe -- --exact symbiote_probe --nocapture",
        ));
        assert!(Path::new(&self.probe_path).starts_with(parent));
        assert_eq!(cmd.iter().any(|arg| arg == "--locked"), has("Cargo.lock"));
        assert!(!cmd.iter().any(|arg| arg == "--workspace"));
        Ok(cmd)
    }

    fn zig_probe(&mut self, stem: &str, target: &str, paths: &[&str]) -> Vec<String> {
        assert_eq!(self.runtime, Runtime::Zig);
        let has = |file: &str| paths.contains(&file);
        self.probe_path = format!("{stem}.symbiote.zig");
        self.checks.push(if has("build.zig") {
            argv("zig build test")
        } else {
            let entry = ["src/root.zig", "src/main.zig", "root.zig", "main.zig"]
                .into_iter()
                .find(|p| has(p))
                .unwrap_or(target);
            vec!["zig".into(), "test".into(), format!("./{entry}")]
        });
        assert_eq!(self.checks.len(), 1);
        assert!(!self.checks[0].iter().any(|arg| arg == "--test-filter"));
        argv("zig test {probe} --test-filter symbiote_probe")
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
        assert!(self.setup.len() <= 1);
        assert_eq!(
            self.checks.len(),
            1 + usize::from(scripts["typecheck"].is_string())
        );
        Ok(())
    }

    fn python(&mut self, paths: &[&str]) {
        assert_eq!(self.runtime, Runtime::Python);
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
        assert_eq!(self.checks.len(), 1);
        assert_eq!(self.checks[0].iter().any(|arg| arg == "pytest"), has_tests);
        if has("uv.lock") {
            assert_eq!(self.setup.len(), 1);
            assert!(self.setup[0].iter().any(|arg| arg == "--frozen"));
        }
    }
}
