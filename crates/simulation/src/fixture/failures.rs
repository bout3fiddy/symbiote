use super::*;
use std::os::unix::fs::symlink;
use symbiote_engine::Sheet;
use symbiote_providers::known_failures;

const RUST: &str = "
works --- FAILED
---- works stdout ----
test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
error: test failed, to rerun pass `-p a --lib`
works --- FAILED
error: test failed, to rerun pass `-p b --lib`
error: test failed, to rerun pass `-p c --lib`

Caused by:
  process didn't exit successfully: `/w/c-f965 --quiet` (signal: 6, SIGABRT: process abort signal)
a/src/lib.rs - one (line 1) --- FAILED
error: doctest failed, to rerun pass `-p a --doc`";

const GO: &str = "
--- FAIL: TestTable (0.00s)
    --- FAIL: TestTable/sub_case (0.00s)
        a_test.go:6: x
FAIL
FAIL\texample.com/m/a\t0.001s
FAIL\texample.com/m/b [build failed]
ok  \texample.com/m/c\t0.002s
FAIL";

const NODE: &str = "
▶ group
  ✖ inner case (0.09429ms)
✖ group (0.249456ms)
✔ fine (0.034667ms)
✖ y.test.mjs (17.642561ms)
ℹ fail 3

✖ failing tests:

test at x.test.mjs:4:38
✖ inner case (0.09429ms)";

const TAP: &str = "
# Subtest: group
    not ok 1 - inner case
    1..1
not ok 2 - group
ok 3 - fine
# fail 2";

const VITEST: &str = "
 \x1b[31m❯\x1b[39m a.test.js \x1b[2m(\x1b[22m\x1b[2m3 tests\x1b[22m\x1b[2m)\x1b[22m
\x1b[31m   \x1b[31m×\x1b[31m adds one\x1b[39m\x1b[32m 3\x1b[2mms\x1b[22m\x1b[39m
\x1b[41m\x1b[1m FAIL \x1b[22m\x1b[49m b.test.js\x1b[2m [ b.test.js ]\x1b[22m
\x1b[41m\x1b[1m FAIL \x1b[22m\x1b[49m a.test.js\x1b[2m > \x1b[22mgroup\x1b[2m > \x1b[22minner case
\x1b[2m Test Files \x1b[22m \x1b[1m\x1b[31m2 failed\x1b[39m\x1b[22m\x1b[90m (2)\x1b[39m
\x1b[2m     Errors \x1b[22m \x1b[1m\x1b[31m1 error\x1b[39m\x1b[22m";

const JEST: &str = "
PASS j/c.test.js
  ● Console
FAIL j/b.test.js (5.123 s)
  ● Test suite failed to run
FAIL j/a.test.js
  ● group › inner case

    > 2 | describe('group', () => { test('inner case', () => { expect(1).toBe(3) }) })
Test Suites: 2 failed, 1 passed, 3 total";

const MOCHA: &str = "
  1) adds one
  ✔ fine
  group
    2) inner case

  1 passing (2ms)
  2 failing

  1) adds one:

      AssertionError [ERR_ASSERTION]: 1 == 2

  2) group
       inner case:";

const ZIG_BUILD: &str = "
+- run test 1/3 passed, 2 failed
error: 'a.test.adds one' failed: expected 1, found 2
error: 'a.test.leaks' leaked: [gpa] (err): memory address 0xfafdb06e0000 leaked:
error: while executing test 'a.test.last', the following test command failed:
error: while executing test 'a.test.dies', the following command terminated with signal 6
src/b.zig:1:30: error: expected type 'u8', found '*const [2:0]u8'
error: the following command failed with 1 compilation errors:
Build Summary: 1/5 steps succeeded; 2 failed; 1/3 tests passed; 2 failed; 1 leaked";

const ZIG_TEST: &str = "
1/4 a.test.adds one...expected 1, found 2
FAIL (TestExpectedEqual)
2/4 a.test.fine...OK
3/4 a.test.text...
====== expected this output: =========
FAIL (TestExpectedEqual)
4/4 a.test.later...SKIP
1 passed; 1 skipped; 2 failed.
1 tests leaked memory.";

const PYTEST: &str = "
FAILED test_a.py::test_one - assert 1 == 2
FAILED test_b.py::test_two[a - b] - AssertionError: assert 'a - b' == 'z[0]'
ERROR test_b.py::test_three - ValueError: x
ERROR test_c.py - SyntaxError: invalid syntax
2 failed, 2 errors in 0.01s";

const BUN: &str = "
a.test.ts:
(fail) adds one [0.35ms]

b.test.ts:

# Unhandled error between tests
 0 pass
 2 fail
 1 error
Ran 2 tests across 2 files. [5.00ms]";

fn observed(runtime: Runtime, output: &str, code: u8) -> Result<String> {
    let case = sample(runtime);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let inventory = repo.discover(Some(runtime))?;
    let mut plan = repo.plan(inventory, runtime)?;
    let script = "import sys; print(sys.argv[1]); sys.exit(int(sys.argv[2]))";
    let show = ["python3", "-c", script, output, &code.to_string()].map(str::to_owned);
    let check = plan.recipe.checks.pop().context("missing check")?;
    let runs_all = check.iter().any(|word| word == "--no-fail-fast");
    assert_eq!(
        runs_all,
        runtime == Runtime::Rust,
        "a red crate hides others"
    );
    plan.recipe.checks = vec![show.into()];
    let snapshot = repo.snapshot(&plan)?;
    let mut sheet = Sheet::default();
    let mut sandbox = Disposable::new(case)?;
    let bin = sandbox.cache.path().join("bin");
    fs::create_dir(&bin)?;
    for program in ["bun", "cargo", "go", "node", "npm", "zig"] {
        symlink("/usr/bin/true", bin.join(program))?;
    }
    let failures = known_failures(&mut sandbox, &plan, &snapshot, &mut sheet)?;
    assert_eq!(sheet.baseline_observed, failures);
    let names: Vec<_> = failures
        .iter()
        .flatten()
        .map(|pair| pair.join(" "))
        .collect();
    Ok(names.join("|"))
}

fn new_python_test() -> Result<()> {
    let dir = tempdir()?;
    let case = Sample {
        manifest: "pytest.ini",
        metadata: "[pytest]\n",
        ..sample(Runtime::Python)
    };
    let repo = init(dir.path(), case)?;
    hardening::switch_on(&repo)?;
    let plan = repo.plan(repo.discover(None)?, case.runtime)?;
    let path = "test_clamp.py";
    assert_eq!(plan.kept_test.as_deref(), Ok(path));
    assert!(plan.hardening.contains_key(path));
    assert!(plan.recipe.test_command(path, Some("test_limit")).is_some());
    Ok(())
}

fn configured_python() -> Result<()> {
    let ini = "testpaths = qa\npython_files =\n    spec_*.py\n    *_case.py\n";
    let project = r#"[tool.pytest.ini_options]
testpaths = ["qa"]
python_files = ["spec_*.py", "*_case.py"]
"#;
    let runtime = Runtime::Python;
    for (manifest, metadata) in [
        ("pytest.ini", format!("[pytest]\n{ini}")),
        ("pyproject.toml", project.to_owned()),
        ("setup.cfg", format!("[tool:pytest]\n{ini}")),
        ("tox.ini", format!("[pytest]\n{ini}")),
    ] {
        let dir = tempdir()?;
        let repo = init(dir.path(), sample(runtime))?;
        fs::write(dir.path().join(manifest), metadata)?;
        fs::create_dir(dir.path().join("qa"))?;
        let tests = ["qa/spec_limit.py", "qa/lower_case.py"];
        for path in tests.into_iter().chain(["spec_tool.py", "qa/support.py"]) {
            fs::write(dir.path().join(path), "def test_limit(): assert False\n")?;
        }
        repo.git(&["add", "."])?;
        repo.git(&["commit", "-qm", "configure tests"])?;
        hardening::switch_on(&repo)?;
        let inventory = repo.discover(None)?;
        for path in tests {
            assert!(inventory.is_test_path(runtime, path), "{manifest} {path}");
        }
        let plan = repo.plan(inventory, runtime)?;
        assert_eq!(plan.recipe.checks[0], ["python3", "-m", "pytest", "-q"]);
        for path in tests {
            assert!(!plan.editable.contains_key(path));
            assert!(plan.context.iter().any(|p| p == path));
            assert!(plan.recipe.test_command(path, None).is_some());
        }
        let own = plan.kept_test.expect("no new test under qa");
        assert!(own.starts_with("qa/spec_") && own.ends_with(".py"));
        assert!(plan.hardening.contains_key(&own));
        assert!(plan.recipe.test_command(&own, Some("test_limit")).is_some());
        assert!(plan.editable.contains_key("spec_tool.py"));
        assert!(plan.editable.contains_key("qa/support.py"));
    }
    let case = Sample {
        manifest: "pytest.ini",
        metadata: "[pytest]\npython_files = spec_*.py\n",
        path: "pytest.py",
        source: "print('no tests ran in 0.01s')\nraise SystemExit(5)\n",
        ..sample(runtime)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let plan = repo.plan(repo.discover(None)?, runtime)?;
    let mut sandbox = Disposable::new(case)?;
    let snapshot = repo.snapshot(&plan)?;
    let mut sheet = Sheet::default();
    let result = known_failures(&mut sandbox, &plan, &snapshot, &mut sheet)?;
    assert_eq!(result, None, "empty collection counted as a pass");
    Ok(())
}

pub(super) fn replay() -> Result<()> {
    configured_python()?;
    new_python_test()?;
    let ended = format!("{RUST}\nerror: 4 targets failed:\n    `-p a --lib`");
    let many = "not ok 1 - works\n".repeat(128) + "# fail 128";
    let (crashed, _) = BUN.rsplit_once('\n').context("closing line")?;
    let (_, alone) = BUN.split_once("[0.35ms]").context("failed test")?;
    for (runtime, output, names) in [
        (
            Runtime::Rust,
            ended.as_str(),
            "rust works|rust #2 works|rust a/src/lib.rs - one|rust -p a --lib|rust -p b --lib|\
             rust -p c --lib|rust signal: 6, SIGABRT: process abort signal|rust -p a --doc",
        ),
        (Runtime::Rust, RUST, ""),
        (
            Runtime::Go,
            GO,
            "go TestTable|go TestTable/sub_case|go example.com/m/a|\
             go example.com/m/b [build failed]",
        ),
        (
            Runtime::Node,
            NODE,
            "node inner case|node group|node y.test.mjs|node #2 inner case",
        ),
        (Runtime::Node, TAP, "node inner case|node group"),
        (
            Runtime::Node,
            VITEST,
            "node b.test.js [ b.test.js ]|node a.test.js > group > inner case|node 1 error",
        ),
        (
            Runtime::Bun,
            JEST,
            "node j/b.test.js|node Test suite failed to run|node j/a.test.js|\
             node group › inner case",
        ),
        (
            Runtime::Node,
            MOCHA,
            "node adds one|node inner case|node #2 adds one|node group",
        ),
        (
            Runtime::Zig,
            ZIG_BUILD,
            "zig a.test.adds one|zig a.test.leaks|zig a.test.dies|\
             zig failed with 1 compilation errors",
        ),
        (
            Runtime::Zig,
            ZIG_TEST,
            "zig a.test.adds one|zig a.test.text|zig 1 tests leaked memory",
        ),
        (
            Runtime::Python,
            PYTEST,
            "test_a.py test_one|test_b.py test_two[a - b]|test_b.py test_three|python test_c.py",
        ),
        (Runtime::Bun, BUN, "a.test.ts adds one|bun 1 error"),
        (Runtime::Bun, crashed, ""),
        (Runtime::Bun, alone, ""),
        (Runtime::Node, many.as_str(), ""),
    ] {
        assert_eq!(observed(runtime, output, 1)?, names, "{output}");
    }
    let killed = observed(Runtime::Node, TAP, 137);
    assert!(killed.is_err(), "read a killed run");
    Ok(())
}
