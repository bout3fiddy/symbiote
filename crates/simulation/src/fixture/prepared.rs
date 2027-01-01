use super::*;
use std::os::unix::fs::PermissionsExt;
use symbiote_providers::sandbox::Local;

const BUILD: &str = r#"set -eu
test "$CARGO_NET_OFFLINE" = true
mkdir -p target
echo "$@" >> target/commands
TZ=UTC touch -t 200001010000 Cargo.toml src/lib.rs
case "$(cat spoiling || :)" in
change) echo more >> Cargo.toml ;;
fail) exit 1 ;;
esac"#;

const CHECK: &str = r#"from pathlib import Path
is_warm = Path("Cargo.toml").stat().st_mtime == 946684800
assert is_warm != Path("spoiling").exists()
assert "more" not in Path("Cargo.toml").read_text()
source = Path("src/lib.rs")
assert ".min(" in source.read_text()
assert source.stat().st_mtime > 946684800
assert Path(".symbiote.json").stat().st_mode & 0o111 == 0o111
assert not Path("gone").exists()
assert Path("new").read_text() == "added"
print(Path("target/commands").read_text() if is_warm else "cold", end="")
assert is_warm or not Path("target").exists()"#;

pub(super) fn replay() -> Result<()> {
    [None, Some("change"), Some("fail")]
        .into_iter()
        .try_for_each(checked)
}

fn checked(spoiling: Option<&str>) -> Result<()> {
    let dir = tempdir()?;
    let case = sample(Runtime::Rust);
    let repo = init(dir.path(), case)?;
    let config = include_str!("../../../../.symbiote.json");
    intent::commit(&repo, ".symbiote.json", Some(config))?;
    intent::commit(&repo, "gone", Some("remove"))?;
    if spoiling.is_some() {
        intent::commit(&repo, "spoiling", spoiling)?;
    }
    let mut plan = repo.plan(repo.discover(None)?, case.runtime)?;
    let snapshot = repo.snapshot(&plan)?;
    let root = snapshot.path();
    let recipe = &mut plan.recipe;
    assert!(recipe.probe_command.iter().any(|arg| arg == "--workspace"));
    assert_eq!(recipe.build.len(), 2);
    let expected = format!(
        "cargo test --quiet --workspace --no-run\n{}\n",
        recipe.checks[0].join(" ")
    );
    for args in &mut recipe.build {
        args.splice(
            ..0,
            ["sh".into(), "-c".into(), BUILD.into(), "build".into()],
        );
    }
    let mut local = Local(&FOLDERS, || false);
    local.prepare(&plan, &snapshot)?;
    local.prepare(&plan, &snapshot)?;
    let source = root.join(case.path);
    fs::write(&source, case.source.replace(case.before, case.after))?;
    fs::File::open(source)?.set_modified(std::time::UNIX_EPOCH)?;
    fs::set_permissions(
        root.join(".symbiote.json"),
        fs::Permissions::from_mode(0o755),
    )?;
    fs::remove_file(root.join("gone"))?;
    fs::write(root.join("new"), "added")?;
    fs::write(root.join(RUNNER), CHECK)?;
    let expected = spoiling.map_or(expected.as_str(), |_| "cold");
    assert_eq!(local.run(&plan, root)?, expected.as_bytes());
    assert!(!expected.is_empty());
    Ok(())
}
