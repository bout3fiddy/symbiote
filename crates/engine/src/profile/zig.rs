use super::*;

pub(super) const PROFILE: Profile = Profile {
    runtime: Runtime::Zig,
    name: "zig",
    manifests: &["build.zig", "build.zig.zon"],
    manifest_required: false,
    extensions: &["zig"],
    ignored: &["build.zig"],
    test: |name, _| matches!(name, "test.zig" | "tests.zig") || name.ends_with("_test.zig"),
    test_command: Some(test_command),
    probe_format: include_str!("zig.txt"),
    matches_probe: |probe| probe.contains("symbiote_probe") && probe.contains("expectEqual("),
    passed: |probe| {
        probe.exact("All 1 tests passed.") && probe.output.contains(".symbiote_probe...OK")
    },
    assertion_exit: 1,
    failure: |probe| {
        if !probe.exact("FAIL (TestExpectedEqual)")
            || !probe.exact("0 passed; 0 skipped; 1 failed.")
        {
            return None;
        }
        let detail = probe
            .output
            .lines()
            .find_map(|s| s.split_once(".symbiote_probe...expected "))?
            .1;
        Some(format!("expected {detail}"))
    },
    prepare,
    updating: None,
};

fn test_command(recipe: &Recipe, path: &str, title: Option<&str>) -> Vec<String> {
    assert_eq!(recipe.runtime, Runtime::Zig);
    let mut args = argv("zig test");
    args.push(format!("./{path}"));
    if let Some(title) = title {
        args.extend(["--test-filter".into(), title.into()]);
    }
    assert_eq!(args.len(), if title.is_some() { 5 } else { 3 });
    args
}

fn prepare(recipe: &mut Recipe, project: &Project<'_>) -> Result<Vec<String>> {
    let stem = project.stem;
    let paths = project.paths;
    let target = project.target;
    assert_eq!(recipe.runtime, Runtime::Zig);
    let has = |file: &str| paths.contains(&file);
    recipe.probe_path = format!("{stem}_symbiote.zig");
    if has("build.zig.zon") {
        recipe.setup.push(argv("zig build --fetch"));
    }
    recipe.checks.push(if has("build.zig") {
        argv("zig build test")
    } else {
        let entry = ["src/root.zig", "src/main.zig", "root.zig", "main.zig"]
            .into_iter()
            .find(|p| has(p))
            .unwrap_or(target);
        vec!["zig".into(), "test".into(), format!("./{entry}")]
    });
    assert_eq!(recipe.checks.len(), 1);
    assert!(!recipe.checks[0].iter().any(|arg| arg == "--test-filter"));
    Ok(test_command(
        recipe,
        &recipe.probe_path,
        Some("symbiote_probe"),
    ))
}
