use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use symbiote_engine::BudgetStop;
use symbiote_providers::boundless::{decode, encode};
use symbiote_providers::catalog::{DEEPSEEK, ERGO};

const FILES: [[&str; 4]; 2] = [
    ["range.ts", "clampToMaximum", "max", "9"],
    ["other.ts", "clampToMinimum", "min", "12"],
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Answered,
    Paused,
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fall {
    Killed,
    Lost,
    Paused,
}

pub(super) fn replay() -> Result<()> {
    for end in [End::Answered, End::Paused, End::Refused] {
        lead(end).with_context(|| format!("{end:?}"))?;
    }
    for fall in [Fall::Killed, Fall::Lost, Fall::Paused] {
        for falls in [1, 3] {
            asked_again(falls, fall).with_context(|| format!("{fall:?} {falls} times"))?;
        }
    }
    unasked()?;
    crowded()
}

fn two_files(dir: &Path) -> Result<Repo> {
    let repo = init(dir, sample(Runtime::Bun))?;
    let [path, name, wrong, _] = FILES[1];
    let source = format!("export const {name} = (n: number, m: number) => Math.{wrong}(n, m)\n");
    fs::write(dir.join(path), source)?;
    repo.git(&["add", path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "other"])?;
    Ok(repo)
}

fn team(
    repo: &Repo,
    end: End,
    fall: Fall,
    falls: usize,
) -> Result<Team<LeadsModel<'_>, Disposable>> {
    assert!(falls <= 3);
    assert!(end == End::Answered || falls == 0);
    Ok(Team {
        model: LeadsModel {
            repo,
            end,
            fall,
            falls,
            asked: 0,
            finder: Value::Null,
        },
        sandbox: Disposable::new(sample(Runtime::Bun))?,
    })
}

fn unasked() -> Result<()> {
    let dir = tempdir()?;
    let repo = two_files(dir.path())?;
    let mut team = team(&repo, End::Answered, Fall::Killed, 1)?;
    crate::delivery::preflight(&repo)?;
    let done = catch_unwind(AssertUnwindSafe(|| round(&repo, &mut team)));
    assert!(done.is_err());
    assert_eq!(repo.recover_workers()?.len(), 1);
    assert_eq!(repo.state()?.asks.len(), 1);
    assert_eq!(repo.write("UPDATE run SET proof = NULL", [])?, 1);
    let done = round(&repo, &mut team)?;
    assert_eq!(done, (Outcome::Ready, None));
    assert_eq!(team.model.asked, 0, "asked about a lost find");
    assert!(repo.state()?.asks.is_empty(), "stuck on a lost find");
    Ok(())
}

fn crowded() -> Result<()> {
    let dir = tempdir()?;
    let repo = two_files(dir.path())?;
    let mut team = team(&repo, End::Answered, Fall::Killed, 0)?;
    crate::delivery::preflight(&repo)?;
    let mut state = repo.state()?;
    let after_ms = symbiote_engine::now_ms()? + 86_400_000;
    let ask = |id| symbiote_engine::Unfinished {
        id,
        cut_offs: 1,
        after_ms,
    };
    (state.sequence, state.asks) = (50, (1..=50).map(ask).collect());
    repo.save(&state)?;
    let full = round(&repo, &mut team).err().map(|error| error.to_string());
    assert_eq!(full.as_deref(), Some("missing run"), "took on too much");
    assert_eq!(repo.state()?.asks, state.asks, "forgot a question");
    state.asks.pop();
    repo.save(&state)?;
    assert_eq!(round(&repo, &mut team)?.0, Outcome::Ready);
    assert_eq!(repo.state()?.asks, state.asks);
    Ok(())
}

fn asked_again(falls: usize, fall: Fall) -> Result<()> {
    let is_killed = fall == Fall::Killed;
    let is_given_up = falls == 3 && fall != Fall::Paused;
    let dir = tempdir()?;
    let repo = two_files(dir.path())?;
    let mut team = team(&repo, End::Answered, fall, falls)?;
    crate::delivery::preflight(&repo)?;
    let mut sealed = Value::Null;
    for nr in 1..=falls {
        let done = catch_unwind(AssertUnwindSafe(|| round(&repo, &mut team)));
        assert_eq!(done.is_err(), is_killed);
        if let Ok(done) = done {
            let first = (nr == 1).then_some(Action::Hunt);
            assert_eq!(done?, (Outcome::Ready, first));
        }
        assert_eq!(repo.recover_workers()?.len(), usize::from(is_killed));
        let mut state = repo.state()?;
        assert!(state.delivery.is_some(), "held up a fix");
        assert!(open_bugs(&repo, false)?.is_empty());
        assert_eq!(state.asks.is_empty(), is_given_up && nr == falls);
        if let Some(ask) = state.asks.first_mut() {
            let tries = [nr, 0][usize::from(fall == Fall::Paused)];
            assert_eq!(
                (ask.id, ask.cut_offs as usize),
                (1, tries),
                "a pause was a try"
            );
            let is_late = ask.after_ms > symbiote_engine::now_ms()?;
            assert_eq!(is_late, !is_killed, "asked again at once");
            ask.after_ms = 0;
            repo.save(&state)?;
        }
        let run = repo.inspect(1, false)?;
        let now = json!([run["stages"], run["seal"]]);
        assert!(nr == 1 || now == sealed, "touched the evidence");
        sealed = now;
    }
    if !is_given_up {
        let done = round(&repo, &mut team)?;
        assert_eq!(done, (Outcome::Ready, None), "did other work first");
        assert_eq!(team.model.asked, 3, "stopped after a find");
        assert_eq!(open_bugs(&repo, false)?.len(), 2, "a find was lost");
    }
    let run = repo.inspect(1, false)?;
    assert_eq!(json!([run["stages"], run["seal"]]), sealed);
    let lost = ["error", "interrupted"][usize::from(is_killed)];
    let mut late = vec![json!(["hunt", lost]); falls];
    late.extend((!is_given_up).then(|| json!(["hunt", "found"])));
    let is_idle = |stage: &&Value| stage["meter"]["calls"].is_null();
    let tries = run["prior_attempts"].as_array().context("no attempts")?;
    assert_eq!(
        tries.iter().filter(is_idle).count(),
        if is_killed { falls } else { 0 }
    );
    assert_eq!(resume::told(&run["prior_attempts"]), json!(late));
    assert!(repo.state()?.asks.is_empty());
    Ok(())
}

fn lead(end: End) -> Result<()> {
    let dir = tempdir()?;
    let repo = two_files(dir.path())?;
    let mut team = team(&repo, end, Fall::Paused, 0)?;
    crate::delivery::preflight(&repo)?;
    let first = round(&repo, &mut team)?;
    assert_eq!(first, (Outcome::Ready, Some(Action::Hunt)));
    let is_paused = end == End::Paused;
    let asked = 3 - usize::from(is_paused);
    assert_eq!(team.model.asked, asked, "asked on");
    let run = repo.inspect(1, false)?;
    let late = run["prior_attempts"].as_array().context("no attempts")?;
    assert_eq!(late.len(), 1, "{late:?}");
    assert_eq!([&late[0]["action"], &late[0]["result"]], ["hunt", "found"]);
    let finder = &run["stages"][0]["meter"]["model"];
    let calls = late[0]["meter"]["calls"].as_array().context("no calls")?;
    let told: Vec<_> = calls
        .iter()
        .map(|call| (&call["model"], &call["instead_of"]))
        .collect();
    let (own, last) = ((finder, &Value::Null), &team.model.finder);
    let expected = match end {
        End::Answered => vec![own; 4],
        End::Paused => vec![own; 3],
        End::Refused => vec![own, own, own, (last, finder), (last, &Value::Null)],
    };
    assert_eq!(told, expected, "hid what it cost");
    let leads = open_bugs(&repo, false)?;
    let count = leads.len();
    assert_eq!(count, 2 - usize::from(is_paused), "a find was lost");
    assert_eq!(json!(leads[0].bug()?.finder), *finder);
    assert_eq!(finder != last, end == End::Refused, "nobody stepped in");
    assert!(
        is_paused || json!(leads[1].bug()?.finder) == *last,
        "named another"
    );
    let elsewhere = &leads[0].bug()?.target;
    assert!(
        run["run"]["target"] != json!(elsewhere),
        "never left the file"
    );
    let worst = leads[count - 1].id;
    let mild = "UPDATE line SET body = json_set(body, '$.claim.severity', 'low')
        WHERE kind = 'bug'";
    assert_eq!(repo.write(mild, [])?, count + 1);
    let sql = "UPDATE line SET
        body = json_set(body, '$.finder', ?1, '$.claim.severity', ?2) WHERE id = ?3";
    assert_eq!(repo.write(sql, (DEEPSEEK, "high", worst))?, 1);
    team.model.finder = json!(DEEPSEEK);
    let mut state = repo.state()?;
    assert!(state.delivery.take().is_some() && state.queue.is_empty());
    repo.save(&state)?;
    let second = round(&repo, &mut team)?;
    assert_eq!(second, (Outcome::Ready, Some(Action::Prove)));
    let next = repo.inspect(2, false)?;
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
) -> Result<(Outcome, Option<Action>)> {
    let mut first = None;
    let run = Controller {
        repo,
        options: options(),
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
    end: End,
    fall: Fall,
    falls: usize,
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
            let is_own = self.finder == ERGO;
            let before_last = messages[messages.len() - 2]["content"].to_string();
            let is_continued = before_last.contains("so it is proven");
            assert_eq!(is_continued, is_own, "the finder read it all again");
            let ([path, _, wrong, _], [_, _, right, _]) = (FILES[own], FILES[1 - own]);
            edits(&[[path, &format!("Math.{wrong}"), &format!("Math.{right}")]])
        } else {
            let is_handed_over = self.repo.state()?.delivery.is_some();
            assert_eq!(is_handed_over, asked > 0, "held up a fix");
            let told = request["messages"].to_string();
            let is_own = told.contains(&format!("{} is wrong", FILES[own][1]));
            assert!(asked == 0 || is_own, "asked about nothing");
            let is_same = request["model"] == self.finder;
            let is_refused = asked == 2 && self.end == End::Refused;
            ensure!(!is_refused || !is_same, "Boundless HTTP 400");
            assert!(asked == 0 || is_same || is_refused, "asked another");
            if asked == 1 && self.falls > 0 {
                self.falls -= 1;
                assert_ne!(self.fall, Fall::Killed, "killed during a question");
                return Err(match self.fall {
                    Fall::Lost => BudgetStop::LOST.into(),
                    _ => BudgetStop("spent").into(),
                });
            }
            self.asked = asked;
            self.finder = request["model"].clone();
            if asked == 2 && self.end == End::Paused {
                return Err(BudgetStop("spent").into());
            }
            let tools = request["tools"].as_array().map(Vec::len);
            assert_eq!(tools, Some(3), "lost its test bench");
            let [path, name, _, limit] = FILES[own ^ asked.min(1)];
            let probe = format!(
                "import {{ test, expect }} from 'bun:test'\n\
                import {{ {name} }} from './{path}'\n\
                test('limit {asked}', () => expect({name}(12, 9)).toBe({limit}))"
            );
            let mut found = json!({"title":format!("{name} is wrong"),"probe":probe});
            if asked > 0 {
                let is_told = told.contains("invalid target");
                found["target"] = json!(if is_told { path } else { "package.json" });
            }
            json!({"finding":if asked < 3 { found } else { Value::Null }})
        };
        decode(input.profile, response(answer))
    }
}
