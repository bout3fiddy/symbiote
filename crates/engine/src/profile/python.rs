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
    ignored: &["setup.py", "conftest.py", "__init__.py"],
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

type Paths = std::collections::BTreeSet<String>;

#[derive(Clone, Debug, Default)]
pub(super) struct Pytest(Option<std::sync::Arc<Paths>>);

impl Pytest {
    pub(super) fn is_test(&self, runtime: Runtime, path: &str) -> bool {
        if runtime == Runtime::Python
            && let Some(paths) = &self.0
        {
            return paths.contains(path);
        }
        runtime.is_test(path)
    }
}

impl Config {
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
        const OUTPUT_BYTES_MAX: usize = crate::project::FILES_MAX * 8;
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
        if let Some(indices) = serde_json::from_slice::<Option<Vec<usize>>>(&output)? {
            assert!(indices.len() <= paths.len());
            assert!(indices.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(indices.last().is_none_or(|&i| i < paths.len()));
            let tests: Paths = indices.iter().map(|&i| paths[i].to_owned()).collect();
            assert_eq!(tests.len(), indices.len());
            self.pytest = Pytest(Some(tests.into()));
        }
        Ok(())
    }
}
