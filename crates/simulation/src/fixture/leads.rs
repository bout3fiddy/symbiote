use super::*;
use symbiote_core::knobs::Trial;
use symbiote_engine::acceptance::Policy;
use symbiote_providers::boundless::{decode, encode};
use symbiote_providers::catalog::{DEEPSEEK, ERGO};

const FILES: [[&str; 4]; 2] = [
    ["range.ts", "clampToMaximum", "max", "9"],
    ["other.ts", "clampToMinimum", "min", "12"],
];

pub(super) fn replay() -> Result<()> {
    lead(true)?;
    lead(false)
}

fn lead(is_cut: bool) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    let [path, name, wrong, _] = FILES[1];
    let source = format!("export const {name} = (n: number, m: number) => Math.{wrong}(n, m)\n");
    fs::write(dir.path().join(path), source)?;
    repo.git(&["add", path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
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
    let asked = 3 - usize::from(is_cut);
    assert_eq!(team.model.asked, asked, "asked on");
    let run = repo.inspect(2, false)?;
    let judged = run["stages"].as_array().context("missing stages")?;
    let judged = judged.iter().find(|stage| stage["action"] == "judge");
    let calls = judged.context("missing judge")?["meter"]["calls"].to_string();
    let finder = team.model.finder.to_string();
    assert_eq!(
        calls.matches(&finder).count(),
        asked + 1,
        "hid what it cost"
    );
    let leads = open_bugs(&repo, false)?;
    let count = leads.len();
    assert_eq!(count, 2 - usize::from(is_cut), "a find was lost");
    assert_eq!(json!(leads[0].finder), team.model.finder);
    let elsewhere = &leads[0].target;
    assert!(
        run["run"]["target"] != json!(elsewhere),
        "never left the file"
    );
    let worst = leads[count - 1].id;
    let sql = "UPDATE bug SET finder = ?1, claim = json_set(claim, '$.severity', ?2) WHERE id = ?3";
    assert_eq!(repo.write(sql, (DEEPSEEK, "high", worst))?, 1);
    team.model.finder = json!(DEEPSEEK);
    let mut state = repo.state()?;
    assert!(state.delivery.take().is_some() && state.queue.is_empty());
    repo.save(&state)?;
    let second = round(&repo, &mut team, &ready)?;
    assert_eq!(second, (Outcome::Ready, Some(Action::Prove)));
    let next = repo.inspect(3, false)?;
    assert_eq!(next["run"]["target"], json!(elsewhere));
    assert_eq!(next["run"]["bug"], worst, "milder first");
    assert_eq!(
        open_bugs(&repo, false)?.len(),
        count - 1,
        "lead worked twice"
    );
    Ok(())
}

fn round(
    repo: &Repo,
    team: &mut Team<LeadsModel<'_>, Disposable>,
    ready: &Policy,
) -> Result<(Outcome, Option<Action>)> {
    let mut first = None;
    let run = Controller {
        repo,
        options: Options {
            delivery: Some(ready.clone()),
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
        let own = usize::from(merge_payload(&request)?["path"] == FILES[1][0]);
        let stage = stage_text(&request);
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
            let ([path, _, wrong, _], [_, _, right, _]) = (FILES[own], FILES[1 - own]);
            edits(&[[path, &format!("Math.{wrong}"), &format!("Math.{right}")]])
        } else {
            let is_handed_over = self.repo.state()?.delivery.is_some();
            assert_eq!(is_handed_over, asked > 0, "held up a fix");
            self.asked = asked;
            self.finder = request["model"].clone();
            let tools = request["tools"].as_array().map(Vec::len);
            assert_eq!(tools, Some(3), "lost its test bench");
            ensure!(asked < 2 || !self.is_cut, "Boundless HTTP 400");
            let [path, name, _, limit] = FILES[own ^ asked.min(1)];
            let probe = format!(
                "import {{ test, expect }} from 'bun:test'\n\
                import {{ {name} }} from './{path}'\n\
                test('limit {asked}', () => expect({name}(12, 9)).toBe({limit}))"
            );
            let mut found = json!({"title":format!("{name} is wrong"),"probe":probe});
            if asked > 0 {
                let is_told = request["messages"].to_string().contains("invalid target");
                found["target"] = json!(if is_told { path } else { "package.json" });
            }
            json!({"finding":if asked < 3 { found } else { Value::Null }})
        };
        decode(input.profile, response(answer))
    }
}
