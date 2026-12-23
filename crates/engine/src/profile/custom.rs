use super::*;

pub(super) const PROFILE: Profile = Profile {
    runtime: Runtime::Custom,
    name: "custom",
    manifests: &[".symbiote.json"],
    manifest_required: false,
    extensions: &[],
    ignored: &[],
    test: |_, _| false,
    test_command: None,
    probe_format: include_str!("custom.txt"),
    recorder: None,
    matches_probe: |_| true,
    passed: |probe| probe.output.trim() == "SYMBIOTE_PASS",
    assertion_exit: 1,
    failure: |probe| {
        let output = probe.output.trim();
        if output.lines().count() != 1 {
            return None;
        }
        output.strip_prefix("SYMBIOTE_FAIL ").map(str::to_owned)
    },
    prepare,
};

fn prepare(recipe: &mut Recipe, project: &Project<'_>) -> Result<Vec<String>> {
    let config = project.config;
    let suffix = config
        .probe_suffix
        .as_ref()
        .context("missing custom suffix")?;
    recipe.probe_path = format!("{}{suffix}", project.stem);
    let cmd = config
        .probe_command
        .clone()
        .context("missing custom command")?;
    assert_eq!(recipe.runtime, Runtime::Custom);
    assert!(cmd.iter().skip(1).any(|arg| arg == "{probe}"));
    Ok(cmd)
}
