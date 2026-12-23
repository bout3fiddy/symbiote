use super::*;
use std::os::unix::fs::symlink;
use symbiote_engine::Meter;
use symbiote_providers::check_sandbox;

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
    let mut plan = repo.plan(inventory, runtime, "", 0)?;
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
    let mut meter = Meter::default();
    let mut sandbox = Disposable::new(case)?;
    let bin = sandbox.cache.path().join("bin");
    fs::create_dir(&bin)?;
    for program in ["bun", "cargo", "go", "node", "npm", "zig"] {
        symlink("/usr/bin/true", bin.join(program))?;
    }
    let reply = check_sandbox(&mut sandbox, &Step::Baseline, &plan, &snapshot, &mut meter)?;
    assert!(matches!(reply, Reply::Baseline(false)));
    let (names, is_unclear) = meter.baseline_observed.context("missing baseline")?;
    assert_eq!(names.is_empty(), is_unclear);
    let names: Vec<_> = names.iter().map(|pair| pair.join(" ")).collect();
    Ok(names.join("|"))
}

pub(super) fn replay() -> Result<()> {
    let ended = format!("{RUST}\nerror: 4 targets failed:\n    `-p a --lib`");
    let many = "not ok 1 - works\n".repeat(32) + "# fail 32";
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
    assert_eq!(observed(Runtime::Node, TAP, 137)?, "", "read a killed run");
    Ok(())
}
