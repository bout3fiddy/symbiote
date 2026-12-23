use super::*;
use symbiote_core::knobs::Trial;
use symbiote_engine::acceptance::Preflight;
use symbiote_providers::boundless::{decode, encode};
use symbiote_providers::catalog::{ERGO, FIXER};

const SOURCE: &str = "export const clampToMaximum = (n: number, limit: number) => \
    Math.max(n, limit)\nexport const clampToMinimum = (n: number, limit: number) => \
    Math.min(n, limit)\n";

pub(super) fn replay() -> Result<()> {
    lead(true)?;
    lead(false)
}

fn lead(is_cut: bool) -> Result<()> {
    let case = Sample {
        source: SOURCE,
        ..sample(Runtime::Bun)
    };
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    repairs::take_side_a(&repo)?;
    let mut team = Team {
        model: LeadsModel {
            is_cut,
            trial: is_cut.then_some(repairs::TRIAL),
            asked: 0,
            finder: Value::Null,
            repo: &repo,
        },
        sandbox: Disposable::new(case)?,
    };
    let ready = crate::delivery::preflight(&repo)?;
    let first = round(&repo, &mut team, &ready)?;
    assert_eq!(first, (Outcome::Ready, Some(Action::Hunt)));
    assert_eq!(team.model.asked, 2, "asked on");
    let run = repo.inspect(2, false)?;
    let judged = run["stages"].as_array().context("missing stages")?;
    let judged = judged.iter().find(|stage| stage["action"] == "judge");
    let calls = judged.context("missing judge")?["meter"]["calls"].to_string();
    let finder = team.model.finder.to_string();
    assert_eq!(calls.matches(&finder).count(), 2, "hid what it cost");
    let mut state = repo.state()?;
    let leads = &mut state.sim_claims;
    let count = leads.len();
    assert_eq!(count, 2 - usize::from(is_cut), "a find was lost");
    assert_eq!(json!(leads[0].finder), team.model.finder);
    leads[0].finder = Some(FIXER.into());
    team.model.finder = json!(FIXER);
    assert!(state.delivery.take().is_some() && state.queue.is_empty());
    symbiote_engine::atomic(&repo.state_dir, "state.json", &serde_json::to_vec(&state)?)?;
    let second = round(&repo, &mut team, &ready)?;
    assert_eq!(second, (Outcome::Ready, Some(Action::Prove)));
    let left = repo.state()?.sim_claims;
    assert_eq!(left.len(), count - 1, "lead worked twice");
    Ok(())
}

fn round(
    repo: &Repo,
    team: &mut Team<LeadsModel<'_>, Disposable>,
    ready: &Preflight,
) -> Result<(Outcome, Option<Action>)> {
    let mut first = None;
    let run = Controller {
        repo,
        options: Options {
            github: Some(ready.clone()),
            trial: team.model.trial,
            ..options()
        },
        emit: &mut |event| {
            if let Event::Dispatch { action, .. } = event {
                first.get_or_insert(action);
            }
        },
    }
    .round(team)?
    .context("missing run")?;
    Ok((run.outcome, first))
}

struct LeadsModel<'a> {
    repo: &'a Repo,
    is_cut: bool,
    trial: Option<Trial>,
    asked: usize,
    finder: Value,
}

impl Model for LeadsModel<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?;
        let messages = request["messages"].as_array().context("missing messages")?;
        let is_more = |m: &&Value| {
            m["content"]
                .to_string()
                .contains("That finding is recorded.")
        };
        let asked = messages.iter().filter(is_more).count();
        let stage = stage_text(&request);
        let lead = stage.contains("clampToMinimum(");
        let answer = if stage.contains("SKEPTICAL REFUTATION") {
            assert_ne!(request["model"], self.finder, "finder judged its own find");
            json!({"approve":true,"reason":"supported"})
        } else if stage.contains("RAW PROPOSED") {
            json!({"approve":true,"reason":"supported"})
        } else if stage.contains("Fix ONLY the single proven") {
            let is_own = self.finder == ERGO && self.trial.is_none();
            let before_last = messages[messages.len() - 2]["content"].to_string();
            let is_continued = before_last.contains("so it is proven");
            assert_eq!(is_continued, is_own, "the finder read it all again");
            let [before, after] = if lead { ["min", "max"] } else { ["max", "min"] };
            edits(&[[
                "range.ts",
                &format!("Math.{before}"),
                &format!("Math.{after}"),
            ]])
        } else {
            let is_handed_over = self.repo.state()?.delivery.is_some();
            assert_eq!(is_handed_over, asked > 0, "held up a fix");
            self.asked = asked;
            self.finder = request["model"].clone();
            ensure!(asked < 2 || !self.is_cut, "Boundless HTTP 400");
            let name = ["clampToMaximum", "clampToMinimum"][asked.min(1)];
            let probe = format!(
                "import {{ test, expect }} from 'bun:test'\n\
                import {{ {name} }} from './range'\n\
                test('limit {asked}', () => expect({name}(12, 9)).toBe({}))",
                [9, 12][asked.min(1)]
            );
            json!({"finding":{"title":format!("{name} is wrong"),"probe":probe}})
        };
        decode(input.profile, response(answer))
    }
}
