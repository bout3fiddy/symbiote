use crate::copies::FOLDERS;
use crate::fixture::init;
use crate::samples::{Sample, edits, sample, whole};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use symbiote_core::{Candidate, Claim, Observation, Proof, REPLAYS, Reply, Step};
use symbiote_engine::{Plan, RUNNER, Runtime, Sheet, Snapshot, bounded};
use symbiote_providers::machine::Machine;
use symbiote_providers::{Sandbox, check_sandbox};
use tempfile::tempdir;

const TEST_NAME: &str = "test_limit";
const RUNNER_BYTES_MAX: usize = 256 * 1024;

pub(super) fn replay() -> Result<()> {
    for runtime in Runtime::ALL {
        let case = sample(runtime);
        assert_eq!(runtime.name().parse(), Ok(runtime));
        assert_eq!(json!(runtime), runtime.name());
        assert!(!runtime.probe_format().is_empty());
        assert!(runtime.matches_probe(case.probe));
        assert!(!runtime.matches_probe(""));
        assert!(!runtime.is_test(case.path));
        assert!(
            !runtime
                .neighbor_candidates(case.path)
                .iter()
                .any(|p| p == case.path)
        );
        if runtime != Runtime::Custom {
            assert!(!runtime.matches_probe("not a probe"));
        }
    }
    for (runtime, path, command) in [
        (
            Runtime::Rust,
            "src/tests.rs",
            "cargo test --quiet --workspace",
        ),
        (Runtime::Zig, "src/test.zig", "zig test ./src/test.zig"),
        (Runtime::Go, "clamp_test.go", "go test -count=1 ."),
        (Runtime::Bun, "range.spec.ts", "bun test ./range.spec.ts"),
        (
            Runtime::Node,
            "range.test.ts",
            "node --test ./range.test.ts",
        ),
        (
            Runtime::Python,
            "test_clamp.py",
            "python3 -m pytest -q ./test_clamp.py",
        ),
    ] {
        check_runtime(sample(runtime), path, command)?;
    }
    check_runtime(
        sample(Runtime::Node),
        "tests/range.ts",
        "node --test ./tests/range.ts",
    )?;
    check_runtime(
        sample(Runtime::Bun),
        "tests/range.ts",
        "bun test ./tests/range.ts",
    )?;
    assert!(Runtime::Rust.is_test("nested/tests/case.rs"));
    assert!(Runtime::Python.is_test("nested/tests/case.py"));
    assert!(Runtime::Zig.is_test("nested/tests.zig"));
    assert!(Runtime::Zig.is_test("src/example_test.zig"));
    assert!(!Runtime::Node.is_test("src/view.test.tsx"));
    assert!(Runtime::Bun.is_test("src/view.test.tsx"));
    assert!(Runtime::Custom.neighbor_candidates("foo.py").is_empty());
    Ok(())
}

fn check_runtime(case: Sample, path: &str, command: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let file = dir.path().join(path);
    fs::create_dir_all(file.parent().context("missing test parent")?)?;
    fs::write(file, TEST_NAME)?;
    fs::write(dir.path().join("query.sql"), "select max(n) from limits\n")?;
    repo.git(&["add", path, "query.sql"])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "add test"])?;
    let rt = case.runtime;
    let inventory = repo.discover(None)?;
    assert_eq!(inventory.choices.len(), 1);
    assert_eq!(inventory.choices[0].runtime, rt);
    assert_eq!(inventory.choices[0].sources, 1);
    assert!(inventory.is_test_path(rt, path));
    assert_ne!(inventory.path_scope(rt)[path], "eligible");
    let mut plan = repo.plan_for_target(inventory, rt, case.path, None, None)?;
    let snapshot = repo.snapshot(&plan)?;
    assert_eq!(snapshot.neighbor_path.as_deref(), Some(path));
    let edit = whole(snapshot.path(), edits(&[["query.sql", "max(", "min("]]))?;
    let patches = snapshot.patched(&plan, &edit).context("SQL repair")?;
    assert_eq!(snapshot.guarded(&plan, &[], &patches)?.recipe.runtime, rt);
    let recipe = &plan.recipe;
    let focused = recipe
        .test_command(path, None)
        .context("missing test command")?;
    assert_eq!(focused.join(" "), command);
    assert!(recipe.test_command(case.path, None).is_none());
    assert!(recipe.test_command(&format!("../{path}"), None).is_none());
    assert!(recipe.test_command(path, Some("")).is_none());
    if matches!(rt, Runtime::Bun | Runtime::Go) {
        let named = recipe.test_command(path, Some("f(1)"));
        let named = named.context("missing named test")?;
        assert!(named.iter().any(|arg| arg.contains(r"f\(1\)")), "{named:?}");
    }
    assert!(recipe.test_command(path, Some("x\ny")).is_none());
    assert_eq!(snapshot.probe_path, recipe.probe_path);
    let dots = recipe
        .probe_path
        .replace(".test.", ".")
        .matches('.')
        .count();
    assert_eq!(dots, 1, "no usual name for a file: {}", recipe.probe_path);
    let mut sandbox = Capture {
        calls: 0,
        request: Value::Null,
    };
    plan.spare_test(true, "the project has it");
    existing_probe(&mut sandbox, &plan, &snapshot, path)?;
    assert_eq!(sandbox.calls, 1);
    plan.recipe.checks.insert(0, vec!["typecheck".into()]);
    plan.missed_tests = vec![path.to_owned()];
    fast_verify(&mut sandbox, &plan, &snapshot, case)?;
    assert_eq!(sandbox.calls, 2);
    assert_eq!(
        sandbox.request["recipe"]["checks"],
        json!([["typecheck"], focused])
    );
    assert_eq!(
        sandbox.request["recipe"]["probe_command"],
        json!(plan.recipe.probe_command)
    );
    assert_eq!(sandbox.request["probe"], case.probe);
    assert!(!snapshot.path().join(RUNNER).exists());
    Ok(())
}

fn existing_probe(
    sandbox: &mut Capture,
    plan: &Plan,
    snapshot: &Snapshot,
    path: &str,
) -> Result<()> {
    let mut sheet = Sheet::default();
    let mut claim: Claim = serde_json::from_value(json!({
        "title":TEST_NAME,"probe":snapshot.source,"existing":plan.target
    }))?;
    let forged = Step::Prove(claim.clone());
    assert!(check_sandbox(sandbox, &forged, plan, snapshot, &mut sheet).is_err());
    assert_eq!(sandbox.calls, 0);
    claim.existing = Some(path.to_owned());
    claim.probe = TEST_NAME.into();
    let reply = check_sandbox(sandbox, &Step::Prove(claim), plan, snapshot, &mut sheet)?;
    let Reply::Prove(probes) = reply else {
        anyhow::bail!("missing observations");
    };
    assert!(
        probes
            .iter()
            .all(|p| matches!(p, Observation::Assertion(_)))
    );
    assert_eq!(sandbox.request["existing"]["path"], path);
    let command = plan
        .recipe
        .test_command(path, Some(TEST_NAME))
        .context("missing named test")?;
    assert_eq!(sandbox.request["existing"]["command"], json!(command));
    Ok(())
}

fn fast_verify(
    sandbox: &mut Capture,
    plan: &Plan,
    snapshot: &Snapshot,
    case: Sample,
) -> Result<()> {
    let claim: Claim = serde_json::from_value(json!({"title":TEST_NAME,"probe":case.probe}))?;
    let edit = whole(snapshot.path(), case.fix())?;
    let proof = Proof {
        claim,
        failure: "expected 9".into(),
        judge_reasons: Vec::new(),
        ways: vec![],
        update: None,
        rest: vec![],
    };
    let step = Step::Verify(Candidate { proof, edit });
    let mut sheet = Sheet {
        fast: true,
        ..Default::default()
    };
    let result = check_sandbox(sandbox, &step, plan, snapshot, &mut sheet)?;
    assert!(matches!(result, Reply::Verify { checks: false, .. }));
    assert!(sandbox.request["existing"].is_null());
    let named: Vec<_> = sheet.meter.checks.iter().map(|check| &check.test).collect();
    assert_eq!(named, [&None, &plan.missed_tests.first().cloned()]);
    let restored = bounded(&snapshot.path().join(case.path), case.source.len())?;
    assert_eq!(restored, case.source.as_bytes());
    Ok(())
}

struct Capture {
    calls: u8,
    request: Value,
}

impl Sandbox for Capture {
    fn machine(&self) -> &dyn Machine {
        &FOLDERS
    }

    fn run(&mut self, _: &Plan, root: &Path) -> Result<Vec<u8>> {
        assert!(self.calls < 2);
        self.calls += 1;
        let script = String::from_utf8(bounded(&root.join(RUNNER), RUNNER_BYTES_MAX)?)?;
        let source = script
            .lines()
            .nth(1)
            .and_then(|line| line.strip_prefix("config = json.loads("))
            .and_then(|line| line.strip_suffix(')'))
            .context("missing runner configuration")?;
        self.request = serde_json::from_str(&serde_json::from_str::<String>(source)?)?;
        let proving = self.calls == 1;
        assert_eq!(self.request["suite"], !proving);
        assert_eq!(self.request["replays"], REPLAYS);
        assert_eq!(self.request["existing"].is_object(), proving);
        let failure = json!({"code":1,"output":"AssertionError: expected 9"});
        let result = json!({
            "checks":proving,
            "timings":(0..=u8::from(!proving)).map(|index| json!({
                "phase":"check","index":index,"code":0,"duration_ms":1
            })).collect::<Vec<_>>(),
            "guards":[],
            "probes":vec![failure;REPLAYS]
        });
        Ok(format!("SYMBIOTE_RESULT={result}\n").into_bytes())
    }
}
