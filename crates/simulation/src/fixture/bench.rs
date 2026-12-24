use super::*;
use symbiote_providers::catalog::ERGO;

const RUNS_MAX: usize = 8;

pub(super) fn replay() -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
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
        assert!(matches!(reply, Reply::Hunt(Some(_))), "gave up: {reply:?}");
        let seen = team.model.seen;
        let runs = if is_down { 0 } else { RUNS_MAX };
        assert!(seen[0].contains("invalid test file"), "ran {}", seen[0]);
        for (index, text) in seen[1..=runs].iter().enumerate() {
            let printed = format!("look {} gives 12", index + 1);
            assert!(
                text.contains(&printed) && text.contains("\"code\":0"),
                "{text}"
            );
        }
        let refusal = ["no test runs left", "sandbox unavailable"][usize::from(is_down)];
        assert!(seen[runs + 1].contains(refusal), "{}", seen[runs + 1]);
        assert_eq!(team.sandbox.0.trips, runs, "ran more than allowed");
        let noted = sheet.meter.calls.iter().flat_map(|call| &call.reads);
        assert_eq!(
            noted.filter(|note| *note == "!0").count(),
            runs,
            "kept no note"
        );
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
                let found = json!({"title":"wrong bound","probe":self.case.probe});
                return Ok(response(json!({"finding":found})));
            }
            let source = format!(
                "import {{ test }} from 'bun:test'\n\
                import {{ clampToMaximum }} from './range.ts'\n\
                test('look', () => console.log('look {turn} gives ' + clampToMaximum(12, 9)))"
            );
            let arguments = json!({"source": if turn == 0 { "" } else { &source }}).to_string();
            let call = json!({"id":format!("run_{turn}"),"type":"function",
                "function":{"name":"run_test","arguments":arguments}});
            Ok(json!({"choices":[{"finish_reason":"tool_calls",
                "message":{"content":"","tool_calls":[call]}}]}))
        })
    }
}
