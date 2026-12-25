use super::*;
use symbiote_providers::catalog::ERGO;

const RUNS_MAX: usize = 8;
const DEEP: &str = "deep/least.ts";
const TRIED: [(&str, &str); 4] = [
    ("console.log('gives ' + clampToMaximum(12, 9))", "gives 12"),
    (
        "console.log('look')",
        "not count as a proof: no test fails.",
    ),
    (
        "throw Object.assign(Error('too many'), { name: 'AssertionError' })",
        "This counts as a proof: look: AssertionError: too many",
    ),
    (
        "console.error('AssertionError: caught'); throw TypeError('no page')",
        "not count as a proof: the test that fails threw an error of another kind",
    ),
];

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::create_dir(dir.path().join("deep"))?;
    fs::write(dir.path().join(DEEP), "export const least = 0\n")?;
    repo.git(&["add", DEEP])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "deep"])?;
    let choices = repo.discover(Some(Runtime::Bun))?;
    let lens = Some(symbiote_core::Lens::Guards);
    let plan = repo.plan_for_target(choices, Runtime::Bun, case.path, lens, Some(ERGO))?;
    let snapshot = repo.snapshot(&plan)?;
    for is_down in [false, true] {
        let mut team = Team {
            model: Tinkerer { case, seen: vec![] },
            sandbox: Shaky(Disposable::new(case)?, is_down),
        };
        let mut sheet = symbiote_engine::Sheet::default();
        let reply = team.execute(&Step::Hunt, &plan, &snapshot, &mut sheet)?;
        let Reply::Hunt(Some(found)) = reply else {
            bail!("gave up: {reply:?}");
        };
        assert_eq!(found.probe, case.probe.trim(), "left on one line");
        let seen = team.model.seen;
        let runs = if is_down { 0 } else { RUNS_MAX };
        assert!(seen[0].contains("invalid test file"), "ran {}", seen[0]);
        for (text, (_, told)) in seen[1..=runs].iter().zip(TRIED.iter().cycle()) {
            assert!(text.contains(told), "{told}: {text}");
        }
        let refusal = ["no test runs left", "sandbox unavailable"][usize::from(is_down)];
        assert!(seen[runs + 1].contains(refusal), "{}", seen[runs + 1]);
        assert_eq!(team.sandbox.0.trips, runs, "ran more than allowed");
        let noted = sheet.meter.calls.iter().flat_map(|call| &call.reads);
        let is_noted = |note: &&String| ["!0", "!1"].contains(&note.as_str());
        assert_eq!(noted.filter(is_noted).count(), runs, "kept no note");
    }
    Ok(())
}

struct Shaky(Disposable, bool);

impl Sandbox for Shaky {
    fn run(&mut self, root: &Path) -> Result<Vec<u8>> {
        ensure!(!self.1, "no machine");
        self.0.run(root)
    }
}

struct Tinkerer {
    case: Sample,
    seen: Vec<String>,
}

impl Model for Tinkerer {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        model::scripted(input, |request| {
            let messages = request["messages"].as_array().context("missing messages")?;
            let results = messages.iter().filter(|m| m["role"] == "tool");
            self.seen = results
                .map(|m| m["content"].to_string().replace('\\', ""))
                .collect();
            let turn = self.seen.len();
            let is_refused = |text: &String| text.contains("sandbox") || text.contains("runs left");
            if self.seen.last().is_some_and(is_refused) {
                let found = json!({"title":"wrong bound","probe":rolled(self.case.probe)});
                return Ok(response(json!({"finding":found})));
            }
            let is_deep = turn > TRIED.len();
            let source = format!(
                "import {{ test }} from 'bun:test'\n\
                import {{ clampToMaximum }} from '{}/range.ts'\n\
                test('look', () => {{ {} }})",
                [".", ".."][usize::from(is_deep)],
                TRIED[turn.saturating_sub(1) % TRIED.len()].0
            );
            let test = match turn {
                0 => json!({"source":""}),
                _ if is_deep => json!({"source":rolled(&source),"target":DEEP}),
                _ => json!({"source":source}),
            };
            Ok(tool_calls(&[("run_test", test)]))
        })
    }
}

fn rolled(source: &str) -> String {
    let text = json!(source.trim()).to_string();
    assert!(!text.contains('\n'));
    text[1..text.len() - 1].to_owned()
}
