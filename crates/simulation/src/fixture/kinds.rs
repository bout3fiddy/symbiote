use super::*;
use resume::AnyStage;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use symbiote_core::dispatch::SPARES_MAX;
use symbiote_providers::boundless::{decode, encode};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Second {
    Found,
    Nothing,
    Cut,
    Changed,
    Killed,
}

pub(super) fn replay() -> Result<()> {
    for (has_bug, second) in [
        (false, Second::Found),
        (false, Second::Nothing),
        (false, Second::Cut),
        (false, Second::Changed),
        (false, Second::Killed),
        (true, Second::Found),
        (true, Second::Cut),
    ] {
        both(has_bug, second).with_context(|| format!("bug {has_bug}, then {second:?}"))?;
    }
    Ok(())
}

fn both(has_bug: bool, second: Second) -> Result<()> {
    let case = sample(Runtime::Bun);
    let dir = tempdir()?;
    let repo = init(dir.path(), case)?;
    fs::create_dir_all(&repo.state_dir)?;
    let mut team = Team {
        model: BothKinds {
            repo: &repo,
            case,
            has_bug,
            second,
            hunts: vec![],
        },
        sandbox: Disposable::new(case)?,
    };
    if second == Second::Nothing {
        round(&repo, &mut team)?;
    }
    if second == Second::Killed {
        let done = catch_unwind(AssertUnwindSafe(|| round(&repo, &mut team)));
        assert!(done.is_err());
        assert_eq!(repo.recover_workers()?.len(), 1);
        assert_eq!(team.model.hunts.len(), 2);
        return looked_later(&repo, &mut team);
    }
    let run = round(&repo, &mut team)?;
    let expected = [Outcome::NoFinding, Outcome::Ready][usize::from(has_bug)];
    assert_eq!(run.outcome, expected);
    let hunts = team.model.hunts.clone();
    let asked = match second {
        Second::Changed => 0,
        Second::Cut => 1 + SPARES_MAX,
        Second::Found | Second::Nothing | Second::Killed => 1,
    };
    assert_eq!(hunts.len(), 1 + asked, "{hunts:?}");
    assert!(!hunts[1..].contains(&hunts[0]), "{hunts:?}");
    let trace = repo.inspect(run.ticket.id, false)?;
    assert_eq!(trace["lens"], hunts[0]);
    let is_answered = matches!(second, Second::Found | Second::Nothing);
    let is_found = second == Second::Found;
    let state = repo.state()?;
    let left = state.changes.len() + state.changes_break.len();
    assert_eq!(left, usize::from(!is_answered), "lost or repeated a file");
    assert_eq!(open_bugs(&repo, false)?.len(), usize::from(is_found));
    let late = &trace["prior_attempts"];
    if !is_answered {
        assert!(trace["also"].is_null(), "{}", trace["also"]);
        let calls = late[0]["meter"]["calls"].as_array();
        let models = calls
            .into_iter()
            .flatten()
            .map(|call| call["model"].as_str());
        assert_eq!(models.collect::<BTreeSet<_>>().len(), asked, "{late}");
        if second == Second::Cut && !has_bug {
            looked_later(&repo, &mut team)?;
        }
        return Ok(());
    }
    let also = json!({"lens":hunts[1],"found":is_found,"covered":"checked minimums"});
    assert_eq!(trace["also"], also);
    let answer = ["no_finding", "found"][usize::from(is_found)];
    assert_eq!(resume::told(late), json!([["hunt", answer]]));
    let calls = late[0]["meter"]["calls"].as_array();
    assert!(calls.is_some_and(|calls| !calls.is_empty()), "hid its cost");
    if has_bug {
        land(&repo, Some(run))?;
        return Ok(());
    }
    looked_twice(&repo, case, &hunts, is_found)
}

fn round(
    repo: &Repo,
    team: &mut Team<BothKinds<'_>, Disposable>,
) -> Result<symbiote_engine::Record> {
    let mut state = repo.state()?;
    state.changes = vec![team.model.case.path.to_owned()];
    state.changes_break.clone_from(&state.changes);
    repo.save(&state)?;
    next_round(repo, team)
}

fn next_round(
    repo: &Repo,
    team: &mut Team<BothKinds<'_>, Disposable>,
) -> Result<symbiote_engine::Record> {
    team.model.hunts.clear();
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    controller.round(team)?.context("missing run")
}

fn looked_later(repo: &Repo, team: &mut Team<BothKinds<'_>, Disposable>) -> Result<()> {
    let lost = *team.model.hunts.last().context("never asked on")?;
    let state = repo.state()?;
    assert!(state.asks.is_empty() && repo.working()?.is_empty());
    let run = next_round(repo, team)?;
    assert_eq!(run.outcome, Outcome::NoFinding);
    assert_eq!(team.model.hunts, [lost], "forgot the second kind");
    assert_eq!(repo.inspect(run.ticket.id, false)?["lens"], lost);
    let state = repo.state()?;
    assert!(state.changes.is_empty() && state.changes_break.is_empty());
    Ok(())
}

fn looked_twice(repo: &Repo, case: Sample, hunts: &[&str], is_found: bool) -> Result<()> {
    let state = repo.state()?;
    let inventory = || repo.discover(Some(Runtime::Bun));
    if !is_found {
        let next = repo.plan(inventory()?, Runtime::Bun, &state.revision, state.cursor)?;
        assert_eq!(json!(next.lens), hunts[0], "that kind was just looked at");
    }
    for (kind, note) in hunts.iter().zip(["checked limits", "checked minimums"]) {
        let lens = Some(serde_json::from_value(json!(kind))?);
        let plan = repo.plan_for_target(inventory()?, Runtime::Bun, case.path, lens, None)?;
        assert_eq!(plan.advice.covered_notes, [note]);
    }
    Ok(())
}

struct BothKinds<'a> {
    repo: &'a Repo,
    case: Sample,
    has_bug: bool,
    second: Second,
    hunts: Vec<&'static str>,
}

impl Model for BothKinds<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?;
        let stage: Value = serde_json::from_str(stage_text(&request))?;
        let told = stage["instructions"].as_str().context("missing words")?;
        let messages = request["messages"].as_array().context("no messages")?;
        let is_more = |m: &Value| m["content"].to_string().contains("finding is recorded.");
        let kind = match told {
            _ if messages.last().is_some_and(is_more) => {
                assert!(self.has_bug, "asked for more after nothing was found");
                return decode(input.profile, nothing(""));
            }
            text if text.contains("permission race gaps") => "guards",
            text if text.contains("amnesia or torn state") => "break",
            _ => return AnyStage(self.case, "supported").complete(input),
        };
        let is_first = !self.hunts.contains(&kind);
        assert!(
            is_first || self.second == Second::Cut,
            "asked for {kind} twice"
        );
        self.hunts.push(kind);
        let title = json!({"title":"upper bound","probe":self.case.probe});
        let mut said = messages.iter().map(|m| m["content"].to_string());
        let goes_on = said.any(|text| text.contains("hunt is over"));
        assert_eq!(goes_on, self.hunts.len() > 1, "another conversation");
        if let [_] = self.hunts[..] {
            if self.second == Second::Changed {
                let source = format!("{}\nexport const more = 1\n", self.case.source);
                fs::write(self.repo.root.join(self.case.path), source)?;
                let commit = ["-c", "commit.gpgSign=false", "commit", "-qam", "newer"];
                self.repo.git(&commit)?;
            }
            let finding = if self.has_bug { title } else { Value::Null };
            let answer = json!({"finding":finding,"covered":"checked limits"});
            return decode(input.profile, response(answer));
        }
        assert!(stage["guidance"]["covered_notes"].is_null());
        ensure!(self.second != Second::Cut, "Boundless HTTP 400");
        assert_ne!(self.second, Second::Killed, "killed during the second kind");
        if self.second == Second::Nothing {
            return decode(input.profile, nothing("checked minimums"));
        }
        let probe = self.case.probe.replace("12", "13");
        assert_ne!(probe, self.case.probe);
        let finding = json!({"title":"limit","probe":probe});
        let answer = json!({"finding":finding,"covered":"checked minimums"});
        decode(input.profile, response(answer))
    }
}

fn nothing(covered: &str) -> Value {
    response(json!({"finding":null,"covered":covered}))
}
