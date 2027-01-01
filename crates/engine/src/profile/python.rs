use super::*;

pub(super) const PROFILE: Profile = Profile {
    runtime: Runtime::Python,
    name: "python",
    manifests: &[
        "pyproject.toml",
        "requirements.txt",
        "setup.py",
        "pytest.ini",
        ".pytest.ini",
        "tox.ini",
        "uv.lock",
        "setup.cfg",
    ],
    manifest_required: false,
    extensions: &["py"],
    ignored: &["setup.py", "conftest.py"],
    test: |name, path| {
        name.starts_with("test_")
            || name.ends_with("_test.py")
            || path.split('/').any(|p| p == "tests")
    },
    test_command: Some(test_command),
    probe_format: include_str!("python.txt"),
    matches_probe: |probe| probe.lines().any(|line| line.starts_with("assert ")),
    passed: |probe| probe.output.trim() == "SYMBIOTE_PASS",
    assertion_exit: 1,
    failure: |probe| {
        let line = probe.output.lines().last()?;
        line.starts_with("AssertionError: ")
            .then(|| line.to_owned())
    },
    prepare,
};

const PATHS: &str = "export PYTHONPATH=\"$PWD:$PWD/src\"; ";

fn test_command(recipe: &Recipe, path: &str, title: Option<&str>) -> Vec<String> {
    assert_eq!(recipe.runtime, Runtime::Python);
    let tested = recipe.checks.iter().flatten().any(|arg| arg == "pytest");
    let mut args = argv(if tested {
        "python3 -m pytest -q"
    } else {
        "python3 -m compileall -q"
    });
    args.push(format!("./{path}"));
    if let Some(title) = title {
        args.extend(["-k".into(), title.into()]);
    }
    assert_eq!(args.len(), if title.is_some() { 7 } else { 5 });
    args
}
fn prepare(recipe: &mut Recipe, project: &Project<'_>) -> Result<Vec<String>> {
    recipe.python(project.paths);
    recipe.probe_path = format!("{}_symbiote.py", project.stem);
    assert_eq!(project.ext, "py");
    assert_ne!(recipe.probe_path, project.target);
    Ok(argv("python3 {probe}"))
}
impl Recipe {
    pub fn opening(&self) -> &'static str {
        let is_python = self.runtime == Runtime::Python;
        let opening = ["", PATHS][usize::from(is_python)];
        assert!(opening.is_empty() || opening.ends_with("; "));
        assert_eq!(opening.is_empty(), !is_python);
        opening
    }

    fn python(&mut self, paths: &[&str]) {
        assert_eq!(self.runtime, Runtime::Python);
        let has = |name| paths.contains(&name);
        let has_tests = self.pytest.0.is_some() || paths.iter().any(|p| self.is_test(p));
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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Paths {
    tests: std::collections::BTreeSet<String>,
    proposed: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Pytest(Option<std::sync::Arc<Paths>>);

impl Pytest {
    pub(super) fn is_test(&self, runtime: Runtime, path: &str) -> bool {
        if runtime == Runtime::Python
            && let Some(paths) = &self.0
        {
            return paths.tests.contains(path);
        }
        runtime.is_test(path)
    }

    pub(super) fn digest_value(&self) -> Result<serde_json::Value> {
        let value = match &self.0 {
            Some(paths) => serde_json::to_value(paths.as_ref())?,
            None => serde_json::Value::Null,
        };
        assert!(value.is_null() || value.is_object());
        assert!(self.0.is_none() == value.is_null());
        Ok(value)
    }

    pub(super) fn is_present(&self) -> bool {
        let present = self.0.is_some();
        assert_eq!(present, self.0.is_some());
        assert!(!present || self.0.as_ref().is_some());
        present
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        let Some(paths) = &self.0 else {
            return 0;
        };
        let tests = paths
            .tests
            .iter()
            .fold(0usize, |acc, path| acc.saturating_add(24 + path.len()));
        let proposed = paths.proposed.iter().fold(0usize, |acc, (key, val)| {
            acc.saturating_add(48)
                .saturating_add(key.len())
                .saturating_add(val.len())
        });
        let bytes = 64usize.saturating_add(tests).saturating_add(proposed);
        assert!(bytes >= 64);
        assert!(bytes >= tests);
        bytes
    }
}

impl Recipe {
    pub(crate) fn proposed_test(&self, target: &str) -> Option<String> {
        if self.runtime == Runtime::Python
            && let Some(paths) = &self.pytest.0
        {
            let path = paths.proposed.get(target)?;
            assert_ne!(path, target);
            assert!(paths.tests.contains(path));
            return Some(path.clone());
        }
        own_test(self.runtime, target, self.package.as_deref())
    }
}

impl Config {
    pub(crate) fn saved_test(&mut self, trace: &crate::Trace, exists: impl Fn(&str) -> bool) {
        let target = &trace.run.target;
        if trace.runtime == Some(Runtime::Python)
            && let Some(paths) = &mut self.pytest.0
            && let Some(path) = own_test(Runtime::Python, target, None)
            && trace.changed.contains(&path)
            && !exists(&path)
        {
            assert_ne!(target, &path);
            assert!(Runtime::Python.is_test(&path));
            let paths = std::sync::Arc::make_mut(paths);
            paths.tests.insert(path.clone());
            paths.proposed.insert(target.clone(), path);
        }
    }

    pub(crate) fn discover_tests<'a>(
        &mut self,
        selected: Option<Runtime>,
        paths: impl Iterator<Item = &'a str> + Clone,
        manifest: impl Fn(&str) -> Result<Vec<u8>>,
    ) -> Result<()> {
        const FILES: [&str; 5] = [
            "pytest.ini",
            ".pytest.ini",
            "pyproject.toml",
            "tox.ini",
            "setup.cfg",
        ];
        const DISCOVERY_SECS: u64 = 10;
        const OUTPUT_BYTES_MAX: usize = 32 * 1024 * 1024;
        assert!(self.pytest.0.is_none());
        if selected.is_some_and(|rt| rt != Runtime::Python) {
            return Ok(());
        }
        let present = |name: &&str| paths.clone().any(|path| path == *name);
        let files = FILES.into_iter().filter(present);
        let paths: Vec<_> = paths.clone().filter(|path| path.ends_with(".py")).collect();
        assert!(paths.len() <= crate::project::FILES_MAX);
        if paths.is_empty() {
            return Ok(());
        }
        let mut settings = Vec::new();
        for name in files {
            settings.push((name, String::from_utf8(manifest(name)?)?));
            if name.ends_with("pytest.ini") {
                break;
            }
        }
        assert!(settings.len() <= FILES.len());
        if settings.is_empty() {
            return Ok(());
        }
        let mut cmd = std::process::Command::new("python3");
        cmd.args(["-I", "-S", "-c", include_str!("pytest.py")]);
        let input = serde_json::to_vec(&(settings, &paths))?;
        let output = crate::process::run(&mut cmd, input, OUTPUT_BYTES_MAX, DISCOVERY_SECS)
            .context("invalid pytest configuration")?;
        if let Some(mut found) = serde_json::from_slice::<Option<Paths>>(&output)? {
            assert!(found.tests.len() + found.proposed.len() <= paths.len());
            assert!(
                found
                    .proposed
                    .keys()
                    .all(|path| !found.tests.contains(path))
            );
            assert!(found.tests.iter().all(|path| path.ends_with(".py")));
            assert!(found.proposed.values().all(|path| path.ends_with(".py")));
            found.tests.extend(found.proposed.values().cloned());
            self.pytest = Pytest(Some(found.into()));
        }
        Ok(())
    }
}
