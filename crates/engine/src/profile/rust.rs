use super::*;

pub(super) const PROFILE: Profile = Profile {
    runtime: Runtime::Rust,
    name: "rust",
    manifests: &["Cargo.toml"],
    manifest_required: true,
    extensions: &["rs"],
    ignored: &["build.rs"],
    test: |name, path| name == "tests.rs" || path.split('/').any(|p| p == "tests"),
    test_command: Some(test_command),
    probe_format: include_str!("rust.txt"),
    matches_probe: |probe| probe.contains("symbiote_probe") && probe.contains("assert_eq!"),
    passed: |probe| probe.output.contains("test result: ok. 1 passed; 0 failed"),
    assertion_exit: 101,
    failure: |probe| {
        let out = &probe.output;
        if !out.contains("test result: FAILED. 0 passed; 1 failed")
            || !out.contains("thread 'symbiote_probe'")
        {
            return None;
        }
        let body = out
            .lines()
            .skip_while(|line| !line.starts_with("assertion ") || !line.contains("left == right"))
            .take(3)
            .collect::<Vec<_>>();
        (body.len() == 3
            && body[1].trim().starts_with("left:")
            && body[2].trim().starts_with("right:"))
        .then(|| body.join("\n"))
    },
    prepare,
    updating: None,
};

fn test_command(recipe: &Recipe, _: &str, title: Option<&str>) -> Vec<String> {
    assert_eq!(recipe.runtime, Runtime::Rust);
    let mut args = cargo_test(recipe.probe_command.iter().any(|arg| arg == "--locked"));
    args.push("--workspace".into());
    if let Some(title) = title {
        args.extend([title.into(), "--".into(), "--exact".into()]);
    }
    assert!(args.iter().any(|arg| arg == "--workspace"));
    args
}

fn cargo_test(locked: bool) -> Vec<String> {
    let mut cmd = argv("cargo test --quiet");
    if locked {
        cmd.push("--locked".into());
    }
    assert_eq!(cmd.len(), 3 + usize::from(locked));
    cmd
}
fn prepare(recipe: &mut Recipe, project: &Project<'_>) -> Result<Vec<String>> {
    let target = project.target;
    let paths = project.paths;
    assert_eq!(recipe.runtime, Runtime::Rust);
    let has = |file: &str| paths.contains(&file);
    let manifest = recipe
        .runtime
        .package_for(target, has)
        .context("missing Cargo.toml")?;
    let parent = Path::new(&manifest)
        .parent()
        .context("missing crate root")?;
    recipe.probe_path = parent
        .join("tests/symbiote_probe.rs")
        .to_string_lossy()
        .into_owned();
    recipe.package = Some(manifest.clone());
    let is_locked = has("Cargo.lock");
    let fetch = ["cargo fetch", "cargo fetch --locked"][usize::from(is_locked)];
    recipe.setup.push(argv(fetch));
    let mut cmd = cargo_test(is_locked);
    let mut suite = cmd.clone();
    suite.extend(argv("--workspace --no-fail-fast"));
    recipe.checks.push(suite);
    cmd.extend(["--manifest-path".into(), manifest.clone()]);
    cmd.extend(argv(
        "--test symbiote_probe -- --exact symbiote_probe --nocapture",
    ));
    assert!(Path::new(&recipe.probe_path).starts_with(parent));
    assert_eq!(cmd.iter().any(|arg| arg == "--locked"), is_locked);
    assert!(!cmd.iter().any(|arg| arg == "--workspace"));
    Ok(cmd)
}
