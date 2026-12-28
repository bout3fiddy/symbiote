use super::*;

pub(super) const PROFILE: Profile = Profile {
    runtime: Runtime::Python,
    name: "python",
    manifests: &[
        "pyproject.toml",
        "requirements.txt",
        "setup.py",
        "pytest.ini",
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
    updating: None,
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
        let has_tests = paths.iter().any(|p| self.runtime.is_test(p));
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
