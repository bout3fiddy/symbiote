use super::*;

pub(super) const PROFILE: Profile = Profile {
    runtime: Runtime::Go,
    name: "go",
    manifests: &["go.mod"],
    manifest_required: true,
    extensions: &["go"],
    ignored: &[],
    test: |name, _| name.ends_with("_test.go"),
    test_command: Some(test_command),
    probe_format: include_str!("go.txt"),
    matches_probe: |probe| probe.contains("TestSymbiote") && probe.contains("symbiote: "),
    passed: |probe| {
        probe.exact("=== RUN   TestSymbiote") && probe.output.contains("--- PASS: TestSymbiote ")
    },
    assertion_exit: 1,
    failure: |probe| {
        if !probe.exact("=== RUN   TestSymbiote")
            || !probe.output.contains("--- FAIL: TestSymbiote ")
        {
            return None;
        }
        let line = probe
            .output
            .lines()
            .find(|line| line.contains("_symbiote_test.go:") && line.contains(": symbiote: "))?;
        Some(line.trim().into())
    },
    prepare,
    updating: None,
};

fn package(path: &str) -> String {
    let pkg = path
        .rsplit_once('/')
        .map_or_else(|| ".".into(), |(dir, _)| format!("./{dir}"));
    assert!(pkg.starts_with('.'));
    assert_eq!(pkg == ".", !path.contains('/'));
    pkg
}

fn test_command(recipe: &Recipe, path: &str, title: Option<&str>) -> Vec<String> {
    assert_eq!(recipe.runtime, Runtime::Go);
    let mut args = argv("go test -count=1");
    if let Some(title) = title {
        let mut pattern = String::from("^");
        for ch in title.chars() {
            if r"\.+*?()|[]{}^$".contains(ch) {
                pattern.push('\\');
            }
            pattern.push(ch);
        }
        pattern.push('$');
        assert!(pattern.len() <= 2 * TITLE_BYTES_MAX + 2);
        args.extend(["-v".into(), "-run".into(), pattern]);
    }
    args.push(package(path));
    assert_eq!(args.len(), if title.is_some() { 7 } else { 4 });
    args
}

fn prepare(recipe: &mut Recipe, project: &Project<'_>) -> Result<Vec<String>> {
    assert_eq!(recipe.runtime, Runtime::Go);
    recipe.probe_path = format!("{}_symbiote_test.go", project.stem);
    recipe.setup.push(argv("go mod download"));
    recipe.checks.push(argv("go test -count=1 ./..."));
    let cmd = test_command(recipe, &recipe.probe_path, Some("TestSymbiote"));
    assert!(recipe.runtime.is_test(&recipe.probe_path));
    assert!(!cmd.iter().any(|arg| arg == "./..."));
    Ok(cmd)
}
