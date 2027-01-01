use super::intent::{
    CHECKED_BY, GUIDE, MODULE, SPEC, TEXT, answers, by_rule, commit, cut_off, ends, hold, killed,
    listed, project, quarters, revive, start,
};
use super::*;
use crate::fuse::{self, SAVES_MAX};
use resume::AnyStage;
use symbiote_core::line::{Kind, LOOKS_MAX, due_again};
use symbiote_core::schedule::{Batch, Places, ordinary_turn};
use symbiote_engine::BudgetStop;
use symbiote_engine::line::{AGENT, Body, Bug, Draft, Progress, Row, take};
use symbiote_providers::boundless::{context_bytes, decode, encode};
use symbiote_providers::catalog::{GLM, GLM_FLASH, MIMO, MODELS};
use symbiote_providers::model::Message;

const CUTS: u64 = 9;
const STARTS_MAX: usize = 32;
const FIRST: &str = "A shown number is never above its limit.";
const SECOND: &str = "Two limits at once keep the lower one.";
const MISREAD: &str = "The definition speaks of the owner.";
const DEFINITION: &str = "NeverAbove == shown <= limit";
const COMMENT: &str = "What is shown stays at or below the limit";
const UNQUOTED: &str = "both copied letter by letter from there";
const REVERSED: &str = "A shown number is never below its limit.";
const OTHER: &str = "docs/other.md";
const OTHERWISE: &str = "a number above the limit may be shown for a moment";
const LEARNT: &str = "Whoever hands on a number hands on the limit as well.";
const STUCK: &str = "CREATE TRIGGER stuck BEFORE INSERT ON stage
    WHEN new.record ->> '$.action' = 'judge' BEGIN SELECT raise(ABORT, 'stuck'); END";
const TWICE: &str = r#"\"patch_error\":\"proposed edit matches a prior failed attempt"#;
const SECOND_TEST: &str = "export const way = 'second'";
const UNTYPED: &str = "export const width: string = 9";
const REFUSED: &str = "a check of the project fails over this file";
const TYPED: &str = r#"{"packageManager":"bun@1.3.5","scripts":{"test":"bun run range.ts",
    "typecheck":"if grep -H 'width: string = 9' *.test.ts; then exit 2; fi"}}"#;
pub(super) const PASSING: &str = "import { test, expect } from 'bun:test'\n\
    test('upper bound', () => { expect(1).toBe(1) })\n";

pub(super) fn replay() -> Result<()> {
    parts(&[
        walked,
        hunted_out,
        turned_down,
        wrong_sentence,
        wrong_promise,
        wrong_words,
        own_words,
        well_known,
        vetoed,
        disputed,
        last_word,
        handed_in,
        never_judged,
        known_already,
        passed_by,
        three_others,
        in_two_places,
        unread_place,
        asked_whose,
        fixed_later,
        withdrawn,
        refused_test,
        withdrawn_at_last,
        paused,
        broken_off,
        gone,
        renewed,
        cut_at_each_save,
        not_to_be_resumed,
        learnt,
        out_until_back,
        led,
        undocumented,
        unsaid,
        unreadable,
        stuck,
        out_of_reach,
        another_time,
        seated,
    ])
}

pub(super) struct Call {
    pub(super) step: &'static str,
    pub(super) model: String,
    pub(super) effort: symbiote_core::knobs::Effort,
    pub(super) request: String,
    pub(super) messages: String,
}

pub(super) struct Crew<'a> {
    pub(super) hunts: Vec<Value>,
    pub(super) fixes: Vec<Value>,
    pub(super) partner_rule: bool,
    pub(super) severity: Option<symbiote_core::Severity>,
    verdict: &'static str,
    pub(super) asked: Vec<Call>,
    meanwhile: &'a dyn Fn() -> Result<()>,
}

impl Crew<'_> {
    pub(super) fn new(hunts: &[Value], verdict: &'static str) -> Self {
        Self {
            hunts: hunts.to_vec(),
            fixes: vec![],
            partner_rule: true,
            severity: None,
            verdict,
            asked: vec![],
            meanwhile: &|| Ok(()),
        }
    }

    fn step(told: &str) -> &'static str {
        let step = [
            ("SKEPTICAL REFUTATION", "judge"),
            ("Fix the single proven bug at its root cause", "repair"),
            ("Repair each entry in evidence.bugs", "repair"),
            ("RAW PROPOSED", "review"),
            ("behaviours\":[", "read"),
            ("invariants\":[", "derive"),
            ("why nothing fits", "find"),
        ];
        let step = step.iter().find(|(mark, _)| told.contains(mark));
        step.map_or("hunt", |(_, step)| *step)
    }

    pub(super) fn steps(&self) -> Vec<&'static str> {
        self.asked.iter().map(|call| call.step).collect()
    }
}

fn check_grades(step: &str, told: &str, stage: &Value) {
    if matches!(step, "hunt" | "judge" | "derive" | "review") {
        assert!(told.contains("regardless of likelihood"));
        assert!(told.contains("irreversible loss or an outage for everyone"));
    }
    if step == "judge" {
        assert!(told.contains("false or unreachable claim"));
        assert!(told.contains("plausible claim with faulty proof"));
        assert!(told.contains("insufficient evidence"));
        assert!(!told.contains("|overfit") && !told.contains("|regression"));
        assert!(!told.contains("|incomplete"));
    }
    let prior = &stage["correction"]["prior"]["repair_probe"];
    if prior.is_object() || matches!(step, "judge" | "review") {
        let request = stage["request"].as_str().unwrap_or_default();
        assert!(!request.contains(r#""harm":"#));
        assert!(prior.get("severity").is_none());
        assert!(!stage["evidence"].to_string().contains(r#""severity":"#));
    }
}

impl Model for Crew<'_> {
    fn context_bytes(&self, messages: &[Message]) -> Result<usize> {
        let bytes = context_bytes(messages)?;
        assert!(bytes >= 2);
        Ok(bytes)
    }

    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?;
        let stage: Value = serde_json::from_str(stage_text(&request))?;
        let told = stage["instructions"].as_str().context("untold")?;
        let step = Self::step(told);
        check_grades(step, told, &stage);
        self.asked.push(Call {
            step,
            model: request["model"].as_str().context("no model")?.to_owned(),
            effort: input.effort,
            request: stage["request"].as_str().unwrap_or_default().to_owned(),
            messages: request["messages"].to_string(),
        });
        let paid = json!({"input_tokens":10,"output_tokens":5});
        match step {
            "judge" if self.verdict.starts_with("wrong") || self.verdict == "sources_disagree" => {
                let told = request["messages"].to_string();
                let is_corrected = [UNQUOTED, SECOND_TEST].iter().any(|one| told.contains(one));
                let asked = stage["request"].as_str().unwrap_or_default();
                let vote = judged(self.verdict, asked, is_corrected);
                decode(input.profile, metered_response(vote, paid))
            }
            "repair" if self.verdict == "no edit" => {
                decode(input.profile, response(json!({"edits":"range.ts"})))
            }
            "repair" => {
                let told = request["messages"].to_string();
                let fix = self.fixes.pop().unwrap_or_else(|| draft(&told));
                let fix = with_rule(&stage, fix, self.partner_rule);
                decode(input.profile, metered_response(fix, paid))
            }
            "judge" if self.severity.is_some() => {
                let vote = json!({"approve":true,"reason":"supported","severity":self.severity,
                    "summary":"The limit is exceeded."});
                decode(input.profile, metered_response(vote, paid))
            }
            "judge" | "review" => {
                let is_late = matches!(self.verdict, "incomplete" | "no edit") && step == "judge";
                let is_late = is_late || self.verdict == "wrong test";
                let verdict = if is_late { "supported" } else { self.verdict };
                let mut vote = AnyStage(sample(Runtime::Bun), verdict).complete(input)?;
                (vote.usage.input_tokens, vote.usage.output_tokens) = (Some(10), Some(5));
                Ok(vote)
            }
            "hunt" => {
                (self.meanwhile)()?;
                let last = request["messages"].as_array().and_then(|all| all.last());
                assert!(!self.hunts.is_empty(), "one hunt too many: {last:?}");
                let answer = self.hunts.remove(0);
                ensure!(!answer.is_null(), BudgetStop("HTTP 429"));
                decode(input.profile, response(answer))
            }
            _ => {
                let family = symbiote_core::model_family(input.profile.id);
                let is_mute = self.verdict == "author alone" && self.hunts[0] != family;
                ensure!(!is_mute, "no answer");
                let at = |path| json!({"how":path,"files":[{"path":path,"why":"It shows."}]});
                let quotes = json!({"rule":"nobody wrote this","source":"nor this"});
                let answer = by_rule(&stage["request"], |told| match (self.verdict, step) {
                    ("stubborn", "find") => json!({"differs":MISREAD,"quotes":quotes}),
                    ("gone", "find") => json!({"how":"It is gone.","files":[]}),
                    ("one place", "find") => at("range.ts"),
                    ("two places", "find") => json!({"places":[at("range.ts"), at("other.ts")]}),
                    _ => answers(step, 0, told),
                });
                decode(input.profile, response(answer))
            }
        }
    }
}

pub(super) fn drafted(told: &str) -> String {
    assert!(!told.is_empty());
    format!(
        "Math.min{}",
        ".bind(null)".repeat(told.matches(TWICE).count())
    )
}

fn with_rule(stage: &Value, mut fix: Value, partner_rule: bool) -> Value {
    if stage["evidence"]["bugs"].is_array() {
        fix = pair::answer(stage, fix);
        if fix["bugs"].is_array() {
            fix["bugs"][0]["invariant"] = json!(LEARNT);
            if !partner_rule {
                fix["bugs"][1]["invariant"] = Value::Null;
            }
            if fix["bugs"][0]["test"].is_string() {
                let edits = fix["edits"].as_array().expect("no edits");
                let paths = edits
                    .iter()
                    .map(|edit| edit["path"].as_str().expect("no file"));
                let count = paths.collect::<std::collections::BTreeSet<_>>().len();
                for bug in fix["bugs"].as_array_mut().expect("no members") {
                    bug["pieces"] = json!(Vec::from_iter(0..count));
                }
            }
        }
    } else {
        fix["invariant"] = json!(LEARNT);
    }
    fix
}

fn draft(told: &str) -> Value {
    let mut fix = sample(Runtime::Bun).fix();
    fix["edits"][0]["after"] = json!(drafted(told));
    fix
}

fn judged(verdict: &str, request: &str, is_corrected: bool) -> Value {
    let (asked, told) = request.split_once('\n').unwrap_or_default();
    let told: Value = serde_json::from_str(told).unwrap_or_default();
    let is_told = asked.contains("a claim about a route nobody can take")
        && asked.contains("probe sets it up wrongly, use \"invalid_probe\"");
    let rule = &told["invariant"];
    let own = [&told["definition"], &told["quote"]].into_iter();
    let own = own.filter_map(Value::as_str).next().unwrap_or_default();
    let (reason, quotes) = match verdict {
        "wrong test" if is_corrected => ("supported", Value::Null),
        "wrong test" => ("invalid_probe", Value::Null),
        "wrong probe" if is_told => ("wrong_behavior", Value::Null),
        "wrong_behavior" => (verdict, Value::Null),
        _ if is_corrected => ("wrong_behavior", Value::Null),
        "sources_disagree" => (
            verdict,
            json!({"rule":rule,"path":OTHER,"source":OTHERWISE}),
        ),
        "wrong path" => (
            "sources_disagree",
            json!({"rule":rule,"path":"range.ts",
            "source":code()}),
        ),
        "wrong other" => (
            "sources_disagree",
            json!({"rule":rule,"path":OTHER,"source":own}),
        ),
        "wrong own" => (
            "sources_disagree",
            json!({"rule":rule,"path":SPEC,"source":"Settles == <>[](shown = limit)"}),
        ),
        "wrong rule" => (
            "wrong_invariant",
            json!({"rule":"nobody wrote this","source":own}),
        ),
        "wrong source" => (
            "wrong_invariant",
            json!({"rule":rule,"source":"nobody wrote this"}),
        ),
        "wrong length" => (
            "wrong_invariant",
            json!({"rule":rule,"source":" NeverAbove "}),
        ),
        "wrong twice" => (
            "wrong_invariant",
            json!({"rule":rule,"source":"above its limit"}),
        ),
        "wrong code" => (
            "wrong_invariant",
            json!({"rule":rule,
            "source":code()}),
        ),
        "wrong comment" => ("wrong_invariant", json!({"rule":rule,"source":COMMENT})),
        _ => ("wrong_invariant", json!({"rule":rule,"source":own})),
    };
    json!({"approve":reason == "supported","reason":reason,"summary":MISREAD,"quotes":quotes})
}

fn code() -> &'static str {
    let case = sample(Runtime::Bun);
    let (code, _) = case.source.split_once(case.before).expect("a mistake");
    assert!(code.len() > 12);
    code
}

pub(super) fn nothing() -> Value {
    json!({"finding":null,"covered":"checked limits"})
}

pub(super) fn found(title: &str, probe: &str) -> Value {
    json!({"finding":{"title":title,"probe":probe,"breaks_invariant":true},
        "covered":"checked limits"})
}

pub(super) fn work(
    repo: &Repo,
    hunts: &[Value],
    verdict: &'static str,
) -> Result<(Outcome, Crew<'static>)> {
    let (outcome, crew) = work_as(repo, Crew::new(hunts, verdict))?;
    assert!(crew.hunts.is_empty(), "a hunt less than expected");
    Ok((outcome, crew))
}

pub(super) fn work_as<'a>(repo: &Repo, model: Crew<'a>) -> Result<(Outcome, Crew<'a>)> {
    work_within(repo, 99, model)
}

fn work_within<'a>(
    repo: &Repo,
    hunts_per_day: u32,
    model: Crew<'a>,
) -> Result<(Outcome, Crew<'a>)> {
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model,
    };
    let run = Controller {
        repo,
        options: hunting(hunts_per_day),
        emit: &mut |_| {},
    }
    .continue_round(&mut team, (0, Held::new()), |_, _, held| {
        pair::join(repo, held)
    })?
    .context("no work")?;
    Ok((run.outcome, team.model))
}

pub(super) fn one(root: &Path) -> Result<Repo> {
    let repo = rebase::prepared_copy(root, "hunt", first_find)?;
    assert_eq!(files(&repo)?.tries, 0);
    Ok(repo)
}

fn first_find(root: &Path) -> Result<()> {
    let repo = start(root)?;
    commit(&repo, "formal/UpperLimit.cfg", Some(CHECKED_BY))?;
    commit(&repo, SPEC, Some(MODULE))?;
    let mut families = std::collections::BTreeSet::new();
    for step in ["derive", "find"] {
        let (_, crew) = work(&repo, &[], "")?;
        assert_eq!(crew.steps(), [step]);
        let model = &crew.asked[0].model;
        let family = symbiote_core::model_family(model).to_owned();
        assert!(families.insert(family), "{model} checks its own sentence");
    }
    assert_eq!(files(&repo)?.tries, 0);
    Ok(())
}

pub(super) fn files(repo: &Repo) -> Result<Row> {
    let rows = listed(repo, Kind::Files)?;
    rows.into_iter().next_back().context("no files row")
}

pub(super) fn at_once(repo: &Repo) -> Result<()> {
    repo.write("UPDATE line SET after_ms = 0", [])?;
    Ok(())
}

fn walked() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    for step in ["derive", "read", "derive", "derive", "find"] {
        assert_eq!(work(&repo, &[], "")?.1.steps(), [step]);
    }
    let (outcome, crew) = work(&repo, &[nothing()], "")?;
    assert_eq!((outcome, crew.asked.len()), (Outcome::NoFinding, 1));
    let told = &crew.asked[0];
    let looks = &repo.report(50)?["standings"]["hunt"][&told.model]["unsound"];
    assert_eq!(looks["tries"], 1.0, "the ranking forgot that look");
    for words in [
        FIRST,
        SPEC,
        "NeverAbove",
        DEFINITION,
        "It clamps.",
        "\"high\"",
    ] {
        assert!(told.request.contains(words), "{words}: {}", told.request);
    }
    assert!(told.messages.contains("Try to break that invariant"));
    assert!(
        told.messages.contains("export const shown"),
        "one file only"
    );
    assert!(!told.request.contains("\"refused\":"));
    let first = files(&repo)?.parent.context("no rule")?;
    repo.mark(&[first], Some(symbiote_core::Severity::Low), None, None)?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["find"]);
    let probe = sample(Runtime::Bun).probe;
    let (outcome, crew) = work(&repo, &[found("upper bound", probe)], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    let steps = crew.steps();
    for step in ["hunt", "judge", "repair", "review"] {
        assert!(steps.contains(&step), "no {step} in {steps:?}");
    }
    for call in &crew.asked {
        assert!(!call.request.contains("\"fixed\":"), "not fixed yet");
        for words in [SECOND, GUIDE, "somebody has set.", "It clamps."] {
            assert!(
                call.request.contains(words),
                "{} without {words}",
                call.step
            );
        }
    }
    landed(&repo)?;
    let spent = repo.hunts_today()?;
    let models = &repo.report(50)?["standings"]["hunt"];
    let models = models.as_object().context("nobody hunted")?.values();
    let kinds = models.flat_map(|model| [&model["sound"], &model["unsound"]]);
    let tried = kinds.filter_map(|kind| kind["tries"].as_f64());
    assert_eq!((spent, tried.sum::<f64>().round()), (2, 2.0));
    told_of(&repo)
}

fn hunted_out() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let bug = resume::found(sample(Runtime::Bun), None)?;
    repo.add_row(&bug.draft())?;
    let work = |hunts_per_day, hunts: &[Value]| {
        let (outcome, crew) = work_within(&repo, hunts_per_day, Crew::new(hunts, "supported"))?;
        Ok::<_, anyhow::Error>((outcome, crew.steps()))
    };
    let (outcome, steps) = work(0, &[])?;
    assert_eq!((outcome, steps[0]), (Outcome::Ready, "judge"));
    for step in ["derive", "read", "derive", "derive", "find", "find"] {
        assert_eq!(work(0, &[])?.1, [step], "waited for a hunt");
    }
    let idle = |limit| work(limit, &[]).err().map(|error| error.to_string());
    assert_eq!(idle(0).as_deref(), Some("no work"), "hunted on");
    commit(&repo, "more.md", Some(TEXT))?;
    assert_eq!(work(0, &[])?.1, ["read"], "left unread");
    assert_eq!(repo.hunts_today()?, 0, "counted another step");
    assert_eq!(work(1, &[nothing()])?.1, ["hunt"]);
    assert_eq!(repo.hunts_today()?, 1);
    assert_eq!(idle(1).as_deref(), Some("no work"), "hunted twice");
    a_day_later(&repo)?;
    assert_eq!(work(1, &[nothing()])?.1, ["hunt"], "no hunt on a new day");
    Ok(())
}

fn landed(repo: &Repo) -> Result<()> {
    let bugs = listed(repo, Kind::Bug)?;
    let [bug, partner] = &bugs[..] else {
        bail!("missing pair")
    };
    assert!(partner.bug()?.hunt.is_none());
    let run = bug.run.context("no run")?;
    let above = repo.above(bug.id)?;
    let proof = &repo.inspect(run, false)?["run"];
    assert_eq!(proof["hunt"], json!(bug.bug()?.hunt));
    assert_eq!(proof["finder"], json!(bug.bug()?.finder));
    let hunted = (Progress::Taken, above[0].bug()?.hunt);
    assert_eq!((above[1].state, above[1].run), hunted);
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    let above = repo.above(bug.id)?;
    let told = above.iter().map(|row| (&*row.words, row.outcome));
    use Outcome::{Landed, Written};
    assert_eq!(
        told.collect::<Vec<_>>(),
        [
            ("upper bound", Some(Landed)),
            (SECOND, Some(Written)),
            (SECOND, Some(Written)),
            ("Nobody sees a number above the limit.", Some(Written)),
            (GUIDE, Some(Written)),
        ]
    );
    for (job, ends) in [
        ("read", [0, 4, 0]),
        ("derive", [0, 6, 4]),
        ("find", [0, 4, 2]),
    ] {
        let ended = quarters(repo, job)?;
        assert_eq!(ended, ends, "{job} not judged by what came below");
    }
    let last = Some(Outcome::NoFinding);
    let looks = ends(repo, Kind::Files)?;
    let after = [last, Some(Written), None, None];
    assert_eq!(looks, after, "no look after a fix");
    assert_eq!(files(repo)?.parent, above[1].parent);
    let promises = ends(repo, Kind::Behaviour)?;
    assert_eq!(promises, [Some(Written), None]);
    let rules = listed(repo, Kind::Behaviour)?;
    assert_eq!(
        rules[1].parent,
        Some(partner.id),
        "learnt from a known rule"
    );
    Ok(())
}

fn told_of(repo: &Repo) -> Result<()> {
    for _ in 0..8 {
        let (_, crew) = work_as(repo, Crew::new(&[nothing()], ""))?;
        let told = &crew.asked[0].request;
        if told.contains("\"repaired\"") {
            assert!(
                told.contains(SECOND) && told.contains("upper bound"),
                "{told}"
            );
            assert!(told.contains("\"files\":[\"range.ts\""), "{told}");
            return Ok(());
        }
    }
    bail!("nobody is told of the fix")
}

fn turned_down() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let probe = sample(Runtime::Bun).probe;
    let mut models = vec![];
    for (tries, title) in (1..=LOOKS_MAX).zip(["first way", "second way", "third way"]) {
        let row = files(&repo)?;
        assert_eq!((row.state, row.tries), (Progress::Waiting, tries - 1));
        let mut hunt = found(title, probe);
        hunt["finding"]["target"] = json!("other.ts");
        let (outcome, crew) = work(&repo, &[hunt], "wrong_behavior")?;
        assert_eq!(outcome, Outcome::Refuted);
        let told = &crew.asked[0];
        let earlier = ["first way", "second way"].iter().take(models.len());
        for known in earlier {
            assert!(told.request.contains(known), "{known} not told");
        }
        let (_, looks) = told.request.split_once('\n').context("no request")?;
        assert_eq!(looks.contains("wrong_behavior"), tries > 1);
        assert!(!models.contains(&told.model), "{} again", told.model);
        models.push(told.model.clone());
        let bugs = listed(&repo, Kind::Bug)?;
        let bug = bugs.last().context("no bug")?;
        assert_eq!((bug.parent, &*bug.words), (Some(row.id), title));
        let run = repo.inspect(bug.run.context("no run")?, false)?;
        assert_eq!(run["run"]["target"], "other.ts", "stayed at the first file");
        assert_eq!(run["companions"], json!(["range.ts"]));
    }
    let row = files(&repo)?;
    let end = (row.state, row.outcome, row.tries);
    assert_eq!(end, (Progress::Done, Some(Outcome::Refuted), LOOKS_MAX));
    assert!(
        ends(&repo, Kind::Behaviour)?.is_empty(),
        "learnt from no bug"
    );
    let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
    assert!(crew.asked[0].request.contains(FIRST));
    assert!(!models.contains(&crew.asked[0].model));
    assert!(files(&repo)?.id > row.id);
    Ok(())
}

fn wrong_itself(repo: &Repo) -> Result<[Option<Outcome>; 3]> {
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let mut waiting = listed(repo, Kind::Files)?.into_iter();
    let row = waiting.find(|row| row.state == Progress::Waiting);
    let row = row.context("no files")?;
    let sql = "UPDATE line SET words = ?1 WHERE id IN (?2, ?3)";
    assert_eq!(repo.write(sql, (REVERSED, row.id, row.parent))?, 2);
    let (outcome, crew) = work(repo, &[hunt], "wrong_invariant")?;
    assert_eq!(outcome, Outcome::Refuted);
    let judges = crew.asked.iter().filter(|call| call.step == "judge");
    assert_eq!(judges.count(), 2, "one judge alone declined it");
    for told in [
        "first hold the sentence against source",
        "its existing tests say",
    ] {
        let is_told = |call: &Call| call.request.contains(told);
        assert!(
            crew.asked.iter().all(is_told),
            "not everybody knows: {told}"
        );
    }
    let map = repo.invariants(10)?;
    let shown = map["invariants"].as_array().context("no list")?;
    let rule = shown.iter().find(|one| json!(row.parent) == one["id"]);
    let is_dropped = &rule.context("gone from the map")?["is_dropped"];
    let bug = listed(repo, Kind::Bug)?.pop().context("no bug")?;
    let above = repo.above(bug.id)?;
    let ends = [0, 1, 2].map(|at| above[at].outcome);
    let is_open = ends[2] == Some(Outcome::Disputed);
    assert_eq!(*is_dropped, !is_open);
    let inbox = repo.inbox(9)?;
    let items = inbox["items"].as_array().context("no items")?;
    let listed = items.iter().filter(|item| item["reason"] == "disputed");
    let listed: Vec<_> = listed
        .map(|item| json!([item["row"], item["title"]]))
        .collect();
    let waits = vec![json!([row.parent, REVERSED]); usize::from(is_open)];
    assert_eq!(listed, waits, "nobody is told of it");
    Ok(ends)
}

fn wrong_sentence() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    use Outcome::{Declined, Disputed, Refuted, Stale};
    let ends = wrong_itself(&repo)?;
    assert_eq!(ends, [Some(Refuted), Some(Declined), Some(Stale)]);
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.steps(), ["derive"], "the formula is lost");
    let told = &crew.asked[0].messages;
    for words in ["refused", REVERSED, MISREAD] {
        assert!(told.contains(words), "{words} not told");
    }
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["find"]);
    let ends = wrong_itself(&repo)?;
    assert_eq!(ends, [Some(Refuted), Some(Declined), Some(Disputed)]);
    let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
    let is_over = crew.asked[0].step == "hunt" && crew.asked[0].request.is_empty();
    assert!(is_over, "a third sentence");
    let rule = listed(&repo, Kind::Invariant)?.pop().context("no rule")?.id;
    for state in ["waiting", "declined"] {
        let again = repo.tell(&Told {
            kind: Kind::Invariant,
            words: REVERSED.into(),
            parent: None,
            files: vec![],
            test: None,
            patch: None,
            overrules: vec![],
        })?;
        let told = json!([again["id"], again["state"], again["note"].is_string()]);
        assert_eq!(told, json!([rule, state, state == "declined"]));
        assert_ne!(again["runs"], json!([]), "forgot what was said");
        if state == "waiting" {
            assert_eq!(work(&repo, &[], "")?.1.steps(), ["find"]);
            refuse(&repo, rule, "It says the opposite.", false)?;
        }
    }
    Ok(())
}

fn wrong_promise() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    for step in ["read", "derive", "find"] {
        assert_eq!(work(&repo, &[], "")?.1.steps(), [step]);
    }
    use Outcome::{Declined, Disputed, Refuted};
    let ends = wrong_itself(&repo)?;
    assert_eq!(ends, [Some(Refuted), Some(Declined), Some(Disputed)]);
    let again = "UPDATE line SET state = 'waiting', outcome = NULL WHERE kind = 'behaviour'";
    assert_eq!(repo.write(again, [])?, 1);
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.steps(), ["derive"]);
    let told = &crew.asked[0].messages;
    assert!(told.contains(REVERSED), "{told}");
    assert!(!told.contains("(declined"), "no person said no");
    let rule = listed(&repo, Kind::Files)?.remove(0).parent;
    let why = "The guide says never above.";
    let ended = refuse(&repo, rule.context("no rule")?, why, false)?;
    assert_eq!(ended.outcome, Some(Declined), "a person has the last word");
    Ok(())
}

fn own_words() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, "formal/UpperLimit.cfg", Some(CHECKED_BY))?;
    commit(&repo, SPEC, Some(MODULE))?;
    let (_, crew) = work(&repo, &[], "")?;
    let author = symbiote_core::model_family(&crew.asked[0].model).to_owned();
    let mut crew = Crew::new(&[json!(author)], "author alone");
    for _ in 0..LOOKS_MAX {
        let (outcome, next) = work_as(&repo, crew)?;
        assert_eq!(outcome, Outcome::Interrupted);
        crew = next;
        at_once(&repo)?;
    }
    let family = |call: &Call| symbiote_core::model_family(&call.model) == author;
    assert!(crew.asked.len() > LOOKS_MAX as usize, "nobody took over");
    assert!(
        crew.asked
            .iter()
            .all(|call| call.step == "find" && !family(call))
    );
    assert!(
        listed(&repo, Kind::Files)?.is_empty(),
        "the author read it again"
    );
    given_up(&repo, &author)
}

fn well_known() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, "formal/UpperLimit.cfg", Some(CHECKED_BY))?;
    commit(&repo, SPEC, Some(MODULE))?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["derive"]);
    let own = "UPDATE line SET added_by = ?1 WHERE kind = 'invariant' AND state = 'waiting'";
    assert_eq!(repo.write(own, [GLM])?, 1);
    let known = "INSERT INTO line (id, kind, parent, same, words, body, added_by, state, outcome)
        SELECT ?1 + id, kind, iif(id = 1, 1, ?1 + 1), ?1, 'known', '{}', ?2, 'done', outcome
        FROM (SELECT 1 AS id, 'files' AS kind, 'stale' AS outcome UNION SELECT 2, 'bug', 'landed')";
    let merged = "INSERT INTO run SELECT ?1, json_set(record, '$.run.id', ?1,
        '$.run.bug', ?1 + 2, '$.outcome', 'landed'), NULL, ?1 FROM run WHERE id = 1";
    let mut at = 100;
    for model in MODELS {
        let count = match *model {
            GLM => 12,
            GLM_FLASH => 11,
            MIMO => 8,
            _ => 4,
        };
        for _ in 0..count {
            assert_eq!(repo.write(known, (at, model))?, 2);
            assert_eq!(repo.write(merged, [at])?, 1);
            at += 10;
        }
    }
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.asked[0].step, "find");
    let reader = symbiote_core::model_family(&crew.asked[0].model);
    assert_ne!(reader, "glm", "the author's family read it again");
    Ok(())
}

fn given_up(repo: &Repo, author: &str) -> Result<()> {
    let again = "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0, after_ms = 0
        WHERE kind = 'invariant' AND outcome = 'interrupted'";
    assert_eq!(repo.write(again, [])?, 1);
    let forget = "UPDATE run SET record = json_set(record, '$.harness_epoch', 1)";
    let mut asked = std::collections::BTreeSet::from([author.to_owned()]);
    for _ in 0..LOOKS_MAX {
        assert!(repo.write(forget, [])? > 0);
        let (outcome, crew) = work(repo, &[], "stubborn")?;
        assert_eq!(outcome, Outcome::Interrupted);
        let model = &crew.asked[0].model;
        assert!(crew.asked.iter().all(|call| call.model == *model));
        let family = symbiote_core::model_family(model).to_owned();
        assert!(asked.insert(family), "{model} had its try");
        at_once(repo)?;
    }
    let over = "UPDATE line SET state = 'done', outcome = 'no_finding' WHERE kind = 'files'";
    assert!(repo.write(over, [])? > 1);
    let takes = "UPDATE line SET takes = ?1 WHERE outcome = 'interrupted'";
    assert_eq!(repo.write(takes, [MODELS.len()])?, 1);
    assert_eq!(work(repo, &[nothing()], "")?.1.steps(), ["hunt"]);
    assert!(
        repo.write(
            "UPDATE line SET outcome = 'written' WHERE kind = 'files'",
            []
        )? > 1
    );
    assert_eq!(repo.write(takes, [MODELS.len() - 1])?, 1);
    let (outcome, crew) = work(repo, &[], "")?;
    assert_eq!((outcome, crew.steps()), (Outcome::Written, vec!["find"]));
    Ok(())
}

fn wrong_words() -> Result<()> {
    use Outcome::{Declined, Refuted, Stale, Written};
    let lives = [
        "wrong probe",
        "wrong rule",
        "wrong source",
        "wrong twice",
        "wrong length",
        "wrong path",
        "wrong other",
        "wrong own",
    ];
    abreast(&lives, |&verdict| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        told_otherwise(&repo)?;
        let hunt = found("upper bound", sample(Runtime::Bun).probe);
        let (outcome, crew) = work(&repo, &[hunt], verdict)?;
        assert_eq!(outcome, Refuted, "{verdict}");
        let judges = crew.asked.iter().filter(|call| call.step == "judge");
        let corrected = judges
            .clone()
            .filter(|call| call.messages.contains(UNQUOTED));
        let counts = (judges.count(), corrected.count());
        let is_sent_back = verdict != "wrong probe";
        assert_eq!(
            counts,
            [(2, 0), (4, 2)][usize::from(is_sent_back)],
            "{verdict}"
        );
        let bug = listed(&repo, Kind::Bug)?.pop().context("no bug")?;
        assert_eq!(
            three(&repo, bug.id)?,
            [Some(Refuted), None, Some(Written)],
            "{verdict}"
        );
        let read = ends(&repo, Kind::Project)?;
        assert!(read.iter().all(Option::is_some), "{verdict}: read again");
        Ok(())
    })?;
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, "formal/UpperLimit.cfg", Some(CHECKED_BY))?;
    let comment = "\\* What is shown stays\n\\* at or below the limit.\nNeverAbove ==";
    commit(&repo, SPEC, Some(&MODULE.replace("NeverAbove ==", comment)))?;
    for step in ["derive", "find"] {
        assert_eq!(work(&repo, &[], "")?.1.steps(), [step]);
    }
    repo.write(
        "UPDATE line SET words = ?1 WHERE words = ?2",
        [REVERSED, FIRST],
    )?;
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let (outcome, _) = work(&repo, &[hunt], "wrong comment")?;
    let bug = listed(&repo, Kind::Bug)?.pop().context("no bug")?;
    let end = [Some(Refuted), Some(Declined), Some(Stale)];
    assert_eq!((outcome, three(&repo, bug.id)?), (Refuted, end.to_vec()));
    let why = format!("The rule says “{REVERSED}”, its source says “{COMMENT}”. {MISREAD}");
    let map = repo.invariants(10)?;
    let shown = map["invariants"].as_array().context("no list")?;
    let rule = shown.iter().find(|one| one["words"] == REVERSED);
    let wrong = rule.and_then(|rule| rule["wrong"].as_str());
    let wrong = wrong.context("no reason")?;
    assert!(wrong.starts_with(&why), "{wrong}");
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.steps(), ["derive"]);
    assert!(crew.asked[0].messages.contains(&why), "not told why");
    Ok(())
}

fn vetoed() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let drop = "UPDATE line SET state = 'done',
        outcome = iif(kind = 'files', 'stale', 'declined')
        WHERE kind IN ('invariant', 'files') AND added_by <> 'symbiote'";
    assert_eq!(repo.write(drop, [])?, 2);
    commit(&repo, SPEC, Some(&format!("{MODULE}\\* More words.\n")))?;
    let (outcome, crew) = work(&repo, &[], "")?;
    assert_eq!(
        (outcome, crew.steps()),
        (Outcome::NoFinding, vec!["derive"])
    );
    let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
    assert_eq!((crew.asked[0].step, &*crew.asked[0].request), ("hunt", ""));
    let end = ends(&repo, Kind::Invariant)?;
    assert_eq!(end, [Some(Outcome::Declined)], "went over a person's no");
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let no = "UPDATE line SET outcome = 'declined' WHERE kind = 'invariant'";
    let veto = || repo.write(no, []).map(|_| ());
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let crew = Crew {
        meanwhile: &veto,
        ..Crew::new(&[hunt], "wrong_invariant")
    };
    assert_eq!(work_as(&repo, crew)?.0, Outcome::Refuted);
    let ends = [files(&repo)?.outcome, ends(&repo, Kind::Invariant)?[0]];
    let is_theirs = [Some(Outcome::Stale), Some(Outcome::Declined)];
    assert_eq!(ends, is_theirs, "two judges took over a person's no");
    Ok(())
}

pub(super) fn told_otherwise(repo: &Repo) -> Result<()> {
    commit(repo, OTHER, Some(&format!("For now {OTHERWISE}.\n")))?;
    set_aside(repo)
}

pub(super) fn dispute(root: &Path) -> Result<(Repo, u64)> {
    let repo = rebase::prepared_copy(root, "disputed", disagree)?;
    let bug = listed(&repo, Kind::Bug)?.pop().context("no bug")?.id;
    assert_eq!(three(&repo, bug)?, [Some(Outcome::Disputed); 3]);
    Ok((repo, bug))
}

fn disagree(root: &Path) -> Result<()> {
    let repo = one(root)?;
    told_otherwise(&repo)?;
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let (outcome, crew) = work(&repo, &[hunt], "sources_disagree")?;
    assert_eq!(outcome, Outcome::Disputed);
    let is_told = |call: &Call| {
        call.request
            .contains("two sources of this project disagree")
    };
    assert!(crew.asked.iter().all(is_told));
    let inbox = repo.inbox(9)?;
    assert_eq!(inbox["items"][0]["reason"], "disputed", "{inbox}");
    for (job, open) in [("derive", 1), ("hunt", 4), ("judge", 8)] {
        let ended = quarters(&repo, job)?;
        assert_eq!(ended, [0, 0, open], "{job} settled before a person did");
    }
    Ok(())
}

pub(super) fn three(repo: &Repo, bug: u64) -> Result<Vec<Option<Outcome>>> {
    let above = repo.above(bug)?.into_iter();
    Ok(above.take(3).map(|row| row.outcome).collect())
}

fn disputed() -> Result<()> {
    let dir = tempdir()?;
    let (repo, bug) = dispute(dir.path())?;
    let mut look = files(&repo)?;
    let rule = look.parent.context("no rule")?;
    let which = refuse(&repo, bug, "It is none.", false).unwrap_err();
    assert!(which.to_string().contains(&format!("row {rule} ")));
    assert_eq!(three(&repo, bug)?, [Some(Outcome::Disputed); 3]);
    let Body::Files(place) = &mut look.body else {
        bail!("no files")
    };
    place.files.truncate(1);
    let other = repo.add_row(&Draft {
        parent: look.parent,
        words: look.words,
        body: look.body,
        added_by: look.added_by,
        run: None,
    })?;
    let (last, now) = (repo.last_run()?, symbiote_engine::now_ms()?);
    let taken = repo.store().change(|db| take(db, other, last, now));
    assert!(taken.is_err(), "took what a disputed rule has below it");
    commit(&repo, SPEC, Some(&format!("{MODULE}\\* More words.\n")))?;
    commit(&repo, "other.ts", Some("export const other = 2\n"))?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["derive"]);
    for _ in 0..8 {
        let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
        let asked = &crew.asked[0];
        assert_eq!((asked.step, &*asked.request), ("hunt", ""), "hunted on");
    }
    let end = ends(&repo, Kind::Invariant)?;
    assert_eq!(end, [Some(Outcome::Disputed)]);
    refuse(&repo, rule, "The guide is right.", true)?;
    let settled = [Outcome::Refuted, Outcome::Refuted, Outcome::Declined].map(Some);
    assert_eq!(three(&repo, bug)?, settled);
    let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
    let asked = &crew.asked[0];
    assert_eq!((asked.step, &*asked.request), ("hunt", ""), "asked again");
    commit(&repo, SPEC, Some(&format!("{MODULE}\\* Other words.\n")))?;
    let (_, crew) = work(&repo, &[], "")?;
    let asked = &crew.asked[0];
    assert_eq!(asked.step, "derive");
    let is_free = asked
        .messages
        .contains(r#"\"checks\":[\"Types\",\"Settles\"]"#);
    assert!(is_free, "asked for a wrong source");
    let corrected = MODULE.replace("shown <= limit", "shown < limit");
    commit(&repo, SPEC, Some(&corrected))?;
    let (_, crew) = work(&repo, &[], "")?;
    assert_eq!(crew.steps(), ["derive"]);
    assert!(crew.asked[0].messages.contains("shown < limit"));
    Ok(())
}

fn last_word() -> Result<()> {
    let why = "The guide is right.";
    let lives = [
        (true, false, [4, 0, 0]),
        (false, false, [4, 0, 0]),
        (true, true, [0, 4, 0]),
        (false, true, [0, 4, 0]),
    ];
    abreast(&lives, |&(is_first, is_source_wrong, derived)| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        told_otherwise(&repo)?;
        let rule = files(&repo)?.parent.context("no rule")?;
        let refuse = || refuse(&repo, rule, why, is_source_wrong).map(drop);
        let mut crew = Crew::new(
            &[found("upper bound", sample(Runtime::Bun).probe)],
            "sources_disagree",
        );
        if is_first {
            crew.meanwhile = &refuse;
        }
        assert_eq!(work_as(&repo, crew)?.0, Outcome::Disputed);
        if !is_first {
            refuse()?;
        }
        let end = ends(&repo, Kind::Invariant)?;
        assert_eq!(
            end,
            [Some(Outcome::Declined)],
            "two judges had the last word"
        );
        assert_eq!(
            quarters(&repo, "derive")?,
            derived,
            "{is_first} {is_source_wrong}"
        );
        assert_eq!(quarters(&repo, "find")?, [0, 0, 1], "blamed its reader");
        let (_, crew) = work_as(&repo, Crew::new(&[nothing(), nothing()], ""))?;
        let asked = &crew.asked[0];
        let step = ["derive", "hunt"][usize::from(is_source_wrong)];
        assert_eq!(asked.step, step, "{is_first} {is_source_wrong}");
        assert_eq!(asked.messages.contains(why), !is_source_wrong);
        Ok(())
    })
    .map(drop)
}

fn handed_in() -> Result<()> {
    const WORDS: &str = "It has to hold for everybody.";
    use Outcome::{Landed, Ready, Refuted, Written};
    let lives = [
        (
            "sources_disagree",
            Refuted,
            [Some(Refuted), None],
            [0, 1, 0],
        ),
        ("supported", Ready, [Some(Landed), Some(Written)], [0, 4, 0]),
    ];
    abreast(&lives, |&(reason, end, after, ended)| {
        let dir = tempdir()?;
        let (repo, bug) = dispute(dir.path())?;
        let told = overruled::say(&repo, WORDS, None, &[])?;
        let is_open = (&told["id"], &told["state"]);
        assert_eq!(is_open, (&json!(bug), &json!("waiting")));
        assert_eq!(three(&repo, bug)?, [None, None, Some(Written)]);
        assert_eq!(quarters(&repo, "derive")?, [0, 1, 0]);
        let (outcome, crew) = work(&repo, &[], reason)?;
        assert_eq!(outcome, end, "two judges took over a person's word");
        assert!(crew.asked.iter().all(|call| call.request.contains(WORDS)));
        if end == Ready {
            let run = repo.above(bug)?[0].run.context("no run")?;
            assert_eq!(repo.land_run(run)?.outcome, Landed);
        }
        let after = [after[0], after[1], Some(Written)];
        assert_eq!(three(&repo, bug)?, after);
        assert_eq!(quarters(&repo, "derive")?, ended, "{end:?}");
        Ok(())
    })
    .map(drop)
}

fn never_judged() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunts = vec![found("upper bound", sample(Runtime::Bun).probe)];
    for _ in 0..9 {
        let (outcome, _) = work(&repo, &hunts, "nonsense")?;
        assert_eq!(outcome, Outcome::Interrupted);
        hunts.clear();
        repo.write("UPDATE next SET after_ms = 0", [])?;
        at_once(&repo)?;
    }
    assert_eq!(ends(&repo, Kind::Bug)?, [Some(Outcome::Interrupted)]);
    assert!(repo.unfinished()?.is_empty());
    assert_eq!(files(&repo)?.outcome, Some(Outcome::Interrupted));
    Ok(())
}

fn known_already() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let case = sample(Runtime::Bun);
    let known = resume::found(case, None)?;
    let probe = known.claim.as_ref().context("no claim")?.probe.clone();
    let add = || repo.add_row(&known.clone().draft()).map(drop);
    let crew = Crew {
        meanwhile: &add,
        ..Crew::new(&[found("upper bound", &probe)], "")
    };
    assert_eq!(work_as(&repo, crew)?.0, Outcome::Duplicate);
    let row = files(&repo)?;
    assert_eq!((row.state, row.tries), (Progress::Waiting, 1));
    repo.write(
        "UPDATE line SET after_ms = ?1 WHERE kind = 'bug'",
        [u32::MAX as u64 * 1000],
    )?;
    let (_, crew) = work(&repo, &[nothing()], "")?;
    let told = &crew.asked[0].request;
    assert!(
        told.contains("duplicate") && told.contains("upper bound"),
        "{told}"
    );
    assert_eq!(files(&repo)?.outcome, Some(Outcome::NoFinding));
    Ok(())
}

fn passed_by() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    for tries in 1..=2 {
        let mut hunt = found("another promise", sample(Runtime::Bun).probe);
        hunt["finding"]["breaks_invariant"] = json!(false);
        hunt["finding"]["target"] = json!("other.ts");
        let (outcome, crew) = work(&repo, &[hunt], "wrong_behavior")?;
        assert_eq!((outcome, crew.steps()[0]), (Outcome::Refuted, "hunt"));
        for call in &crew.asked[1..] {
            assert_eq!(call.request, "", "{} told of an invariant", call.step);
        }
        let bugs = listed(&repo, Kind::Bug)?;
        let bug = bugs.last().context("no bug")?;
        assert_eq!((bugs.len(), bug.parent), (tries, None));
        let row = files(&repo)?;
        let end = (tries == 2).then_some(Outcome::Interrupted);
        assert_eq!((row.tries as usize, row.outcome), (tries, end));
    }
    Ok(())
}

fn three_others() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let told = report(&repo, "12 is shown and the limit is 9", None, None)?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["find"]);
    let mut models = std::collections::BTreeSet::new();
    for number in (12..).take(LOOKS_MAX as usize) {
        let probe = sample(Runtime::Bun)
            .probe
            .replace("12", &number.to_string());
        let mut hunt = found(&format!("another promise, {number}"), &probe);
        hunt["finding"]["breaks_invariant"] = json!(false);
        hunt["finding"]["target"] = json!("other.ts");
        let (outcome, crew) = work(&repo, &[hunt], "wrong_behavior")?;
        assert_eq!(outcome, Outcome::NoFinding);
        assert_eq!(crew.steps(), ["hunt"]);
        let call = &crew.asked[0];
        assert!(models.insert(call.model.clone()), "asked somebody twice");
        let prompt = call.messages.replace('\\', "");
        assert!(prompt.contains("Reproduce only the behavior in request.report"));
        assert!(prompt.contains("Among defects that meet the objective"));
        assert!(prompt.contains(r#"breaks_invariant":true"#));
        assert!(!prompt.contains("you may report that one instead"));
    }
    let row = files(&repo)?;
    let end = Some(Outcome::NoFinding);
    assert_eq!((row.tries, row.outcome), (LOOKS_MAX, end));
    let bugs = listed(&repo, Kind::Bug)?;
    assert_eq!(bugs.len(), 1, "listed an unrelated finding");
    let report = bugs.iter().find(|row| told["id"] == row.id);
    assert_eq!(report.context("no report")?.outcome, end);
    Ok(())
}

fn out_of_hand(repo: &Repo, path: &str) -> Result<()> {
    let stuck = format!(
        "CREATE TRIGGER stuck BEFORE UPDATE ON line
        WHEN new.state = 'taken' AND new.words LIKE '12 is shown%'
            AND coalesce(new.body ->> '$.files[0].path', '') = '{path}'
        BEGIN SELECT raise(ABORT, 'stuck'); END"
    );
    repo.write(&stuck, []).map(drop)
}

fn unread_place() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    report(&repo, "12 is shown and the limit is 9", None, None)?;
    assert_eq!(work(&repo, &[], "two places")?.1.steps(), ["find"]);
    out_of_hand(&repo, "range.ts")?;
    for _ in 0..LOOKS_MAX {
        assert_eq!(reports(&repo, None)?[0]["state"], "waiting");
        assert_eq!(work(&repo, &[nothing()], "")?.0, Outcome::NoFinding);
        at_once(&repo)?;
    }
    let told = reports(&repo, None)?.remove(0);
    assert_eq!(told["state"], "interrupted", "one place was never read");
    Ok(())
}

fn in_two_places() -> Result<()> {
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let plain = [(false, ""), (true, ""), (false, "stuck")];
    let gone = [(false, "gone"), (true, "gone"), (true, "lost")];
    let lives = [plain, gone].concat();
    abreast(&lives, |&(is_first, other)| {
        let dir = tempdir()?;
        let repo = start(dir.path())?;
        let told = report(&repo, "12 is shown and the limit is 9", None, None)?;
        assert_eq!(work(&repo, &[], "two places")?.1.steps(), ["find"]);
        let is_open = |state: &str| -> Result<()> {
            let bugs = listed(&repo, Kind::Bug)?;
            let report = bugs.iter().find(|row| told["id"] == row.id);
            let end = report.context("no report")?.outcome;
            assert_eq!(end, None, "over {state}, first: {is_first}");
            Ok(())
        };
        let land = || -> Result<()> {
            assert_eq!(
                work(&repo, std::slice::from_ref(&hunt), "supported")?.0,
                Outcome::Ready
            );
            let fix = repo.approvals()?[0].run.context("missing fix")?;
            is_open("before the fix is in")?;
            repo.land_run(fix).map(drop)
        };
        let later = "UPDATE line SET after_ms = 1 << 52
            WHERE state = 'waiting' AND body ->> '$.files[0].path' = ?1 AND added_by <> 'symbiote'";
        let last = ["range.ts", "other.ts"][usize::from(is_first)];
        assert_eq!(repo.write(later, [last])?, 1);
        if is_first {
            land()?;
            at_once(&repo)?;
        }
        match other {
            "stuck" => out_of_hand(&repo, "other.ts")?,
            "gone" => commit(&repo, "other.ts", None)?,
            "lost" => {
                commit(&repo, "other.ts", None)?;
                out_of_hand(&repo, "")?;
            }
            _ => {}
        }
        let is_sought = other == "gone";
        let hunts = vec![nothing(); usize::from(!is_sought)];
        for _ in 0..LOOKS_MAX {
            is_open("with a place to go")?;
            let (end, crew) = work_as(&repo, Crew::new(&hunts, other))?;
            if other != "lost" {
                assert_eq!(end, Outcome::NoFinding);
                assert_eq!(crew.steps(), [["hunt", "find"][usize::from(is_sought)]]);
            }
            repo.write("UPDATE line SET after_ms = 0 WHERE after_ms < 1 << 52", [])?;
        }
        if !is_first && !is_sought {
            is_open("with its first place")?;
            at_once(&repo)?;
            land()?;
        }
        let bugs = listed(&repo, Kind::Bug)?;
        let report = bugs.iter().find(|row| told["id"] == row.id);
        let is_fixed = is_first || !is_sought;
        let end = [Outcome::NoFinding, Outcome::Landed][usize::from(is_fixed)];
        assert_eq!(report.context("no report")?.outcome, Some(end));
        Ok(())
    })
    .map(drop)
}

fn asked_whose() -> Result<()> {
    let lives = [
        (json!(true), false),
        (json!(false), false),
        (Value::Null, true),
        (json!("yes"), true),
    ];
    abreast(&lives, |(flag, is_asked_again)| {
        let is_asked_again = *is_asked_again;
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        let claim = found("upper bound", sample(Runtime::Bun).probe);
        let mut hunts = vec![claim.clone()];
        hunts[0]["finding"]["breaks_invariant"] = flag.clone();
        if flag.is_null() {
            let first = hunts[0]["finding"].as_object_mut();
            first.context("no find")?.remove("breaks_invariant");
        }
        hunts.extend(is_asked_again.then_some(claim));
        let (outcome, crew) = work(&repo, &hunts, "supported")?;
        assert_eq!(outcome, Outcome::Ready);
        let is_told = crew.asked[1].messages.contains("has to be true or false");
        assert_eq!(
            (crew.asked[1].step == "hunt", is_told),
            (is_asked_again, is_asked_again)
        );
        let is_own = *flag != false;
        let row = files(&repo)?;
        let parent = listed(&repo, Kind::Bug)?[0].parent;
        assert_eq!(parent, is_own.then_some(row.id), "{flag}");
        let state = [Progress::Waiting, Progress::Taken][usize::from(is_own)];
        assert_eq!((row.state, row.tries), (state, 1), "{flag}");
        let map = repo.invariants(10)?;
        let bug = &map["invariants"][0]["bugs"][0];
        assert_eq!(bug["words"], "upper bound");
        assert_eq!(bug["is_other"], !is_own, "{bug}");
        Ok(())
    })
    .map(drop)
}

fn fixed_later() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunt = found("upper bound", sample(Runtime::Bun).probe);
    let (outcome, _) = work(&repo, &[hunt], "incomplete")?;
    assert!(symbiote_core::bug::is_real(outcome), "{outcome:?}");
    assert_eq!(
        files(&repo)?.state,
        Progress::Taken,
        "looked on while it is open"
    );
    let (outcome, crew) = work(&repo, &[], "supported")?;
    assert_eq!(outcome, Outcome::Ready);
    assert!(crew.steps().contains(&"repair") && crew.steps().contains(&"review"));
    for call in &crew.asked {
        assert!(call.request.contains(FIRST), "{} without a word", call.step);
        assert!(call.request.contains(DEFINITION));
    }
    let row = files(&repo)?;
    assert_ne!(row.run, Some(1));
    let other = "UPDATE line SET run = 1, tries = 2, takes = 2 WHERE id = ?1";
    assert_eq!(repo.write(other, [row.id])?, 1);
    let bug = listed(&repo, Kind::Bug)?.remove(0);
    assert_eq!(
        repo.land_run(bug.run.context("no fix")?)?.outcome,
        Outcome::Landed
    );
    let row = files(&repo)?;
    assert_eq!(
        (row.state, row.run),
        (Progress::Taken, Some(1)),
        "ended for another hunt"
    );
    Ok(())
}

fn withdrawn() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunts = [found("no break", PASSING), json!({"finding":null})];
    let (outcome, crew) = work(&repo, &hunts, "")?;
    assert_eq!((outcome, crew.asked.len()), (Outcome::NoFinding, 2));
    assert_eq!(files(&repo)?.state, Progress::Waiting, "a claim is no look");
    let hunts = [found("no break", PASSING), found("no break", PASSING)];
    assert_eq!(work(&repo, &hunts, "")?.0, Outcome::Unproven);
    let (outcome, crew) = work(&repo, &[nothing()], "")?;
    assert_eq!(outcome, Outcome::NoFinding);
    assert!(crew.asked[0].request.contains("did_not_fail"));
    let row = files(&repo)?;
    assert_eq!((row.outcome, row.tries), (Some(outcome), LOOKS_MAX));
    Ok(())
}

fn refused_test() -> Result<()> {
    let probe = sample(Runtime::Bun).probe;
    let refused = Outcome::Unproven;
    let lives = [("", refused), (SECOND_TEST, Outcome::Ready)];
    abreast(&lives, |&(second, outcome)| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        let second = format!("{probe}\n{second};\n");
        let hunts = [found("upper bound", probe), found("upper bound", &second)];
        let (end, crew) = work(&repo, &hunts, "wrong test")?;
        assert_eq!(end, outcome);
        let mut proofs = vec![Some(refused), Some(outcome)];
        if outcome == Outcome::Ready {
            proofs.push(None);
        }
        assert_eq!(ends(&repo, Kind::Proof)?, proofs);
        let tests = crew.asked.iter().filter(|call| call.step == "hunt");
        let tests: Vec<_> = tests.collect();
        let [first, last] = tests[..] else {
            bail!("{} tests", tests.len())
        };
        assert!(!first.messages.contains(MISREAD));
        assert!(last.messages.contains(MISREAD), "nobody said why");
        let family = |call: &Call| symbiote_core::model_family(&call.model).to_owned();
        let writers = [family(first), family(last)];
        assert_ne!(writers[0], writers[1], "one model wrote both tests");
        let mut judges = crew.asked.iter().filter(|call| call.step == "judge");
        assert!(judges.all(|judge| judge.model != first.model));
        let last = crew.asked.iter().rfind(|call| call.step == "judge");
        assert!(last.is_some_and(|judge| !writers.contains(&family(judge))));
        Ok(())
    })
    .map(drop)
}

pub(super) fn untyped_test() -> Result<()> {
    use symbiote_core::Severity::{Critical, Low};
    let probe = sample(Runtime::Bun).probe;
    let untyped = format!("{probe}\n{UNTYPED};\n");
    let mut mended = [found("upper bound", &untyped), found("upper bound", probe)];
    mended[0]["finding"]["severity"] = json!(Low);
    mended[1]["finding"]["severity"] = json!(Critical);
    let stuck = [
        found("upper bound", &untyped),
        found("upper bound", &untyped),
    ];
    let mut silent = mended.clone();
    silent[0]["finding"]["severity"] = json!(Critical);
    silent[1]["finding"]["severity"] = Value::Null;
    let mut malformed = silent.clone();
    malformed[1]["finding"]["severity"] = json!(["high"]);
    let lives = [
        (malformed, Outcome::Ready, Some(Critical), None),
        (mended, Outcome::Ready, Some(Low), Some(Critical)),
        (silent, Outcome::Ready, Some(Critical), None),
        (stuck, Outcome::Unproven, None, Some(Critical)),
    ];
    abreast(&lives, |(hunts, outcome, first, judged)| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        commit(&repo, "package.json", Some(TYPED))?;
        let mut crew = Crew::new(hunts, "supported");
        crew.severity = *judged;
        let (end, crew) = work_as(&repo, crew)?;
        assert!(crew.hunts.is_empty());
        assert_eq!(end, *outcome);
        let tests = crew.asked.iter().filter(|call| call.step == "hunt");
        let told: Vec<_> = tests.map(|call| call.messages.contains(REFUSED)).collect();
        assert_eq!(told, [false, true], "nobody named the type check");
        let judges = crew.asked.iter().filter(|call| call.step == "judge");
        assert_eq!(judges.count() > 0, *outcome == Outcome::Ready);
        if end == Outcome::Ready {
            let bugs = listed(&repo, Kind::Bug)?;
            let bug = bugs[0].bug()?;
            assert_eq!(bug.claim.as_ref().and_then(|c| c.severity), *first);
            assert_eq!(bug.harm, *judged);
            let run = repo.inspect(bug.hunt.context("no finder")?, false)?;
            let finder = &run["stages"][0]["meter"]["calls"][0];
            assert_eq!(finder["severity"], json!(first));
            assert_eq!(finder["model"], json!(bug.finder));
            let reviews = crew.asked.iter().filter(|call| call.step == "review");
            assert_eq!(reviews.count(), 4, "forgot that the bug is critical");
        }
        Ok(())
    })
    .map(drop)
}

fn is_answered(repo: &Repo, bugs: usize) -> Result<bool> {
    let kept = "SELECT json_quote(who) FROM talk
        WHERE coalesce(record ->> '$.reply', record ->> '$.answer') IS NOT NULL";
    let kept = repo.read::<String>(kept, [])?;
    assert!(kept.len() <= 1, "{kept:?}");
    Ok(!kept.is_empty() || listed(repo, Kind::Bug)?.len() > bugs)
}

fn withdrawn_at_last() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunts = [found("no break", PASSING), json!({"finding":null})];
    let last = "UPDATE line SET state = 'waiting', outcome = NULL, tries = ?1, takes = ?1
        WHERE kind = 'files' AND added_by <> 'symbiote'";
    let hold = "UPDATE line SET after_ms = 4000000000000
        WHERE kind = 'files' AND added_by = 'symbiote'";
    assert!(repo.write(hold, [])? > 0);
    cut_off(&repo, SAVES_MAX)?;
    let mut cuts = 0;
    for saves in 0..=10 {
        repo.write(last, [LOOKS_MAX - 1])?;
        let bugs = listed(&repo, Kind::Bug)?.len();
        fuse::refuel(&repo.store(), saves)?;
        let first = work_as(&repo, Crew::new(&hunts, ""));
        revive(&repo)?;
        if first.is_err() {
            cuts += 1;
            let left = &hunts[usize::from(is_answered(&repo, bugs)?)..];
            assert_eq!(work_as(&repo, Crew::new(left, ""))?.0, Outcome::NoFinding);
        }
        let row = files(&repo)?;
        let end = (row.outcome, row.tries);
        assert_eq!(
            end,
            (Some(Outcome::Unproven), LOOKS_MAX),
            "cut after {saves}"
        );
        let claims = listed(&repo, Kind::Bug)?;
        let end = claims.last().context("no claim")?.outcome;
        assert_eq!(end, Some(Outcome::NoFinding), "no claim was taken back");
        assert!(repo.unfinished()?.is_empty());
    }
    assert_eq!(cuts, 10);
    Ok(())
}

fn paused() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    for _ in 0..=LOOKS_MAX {
        let now = symbiote_engine::now_ms()?;
        let (outcome, crew) = work(&repo, &[Value::Null], "")?;
        assert_eq!(
            (outcome, crew.steps()),
            (Outcome::Interrupted, vec!["hunt"])
        );
        let row = files(&repo)?;
        assert_eq!((row.state, row.tries), (Progress::Taken, 1), "gave it up");
        let after = repo.read::<u64>("SELECT json_quote(after_ms) FROM next", [])?;
        assert!(Some(now) < after.first().copied(), "did not wait");
        wake(&repo)?;
    }
    assert_eq!(work(&repo, &[nothing()], "")?.0, Outcome::NoFinding);
    assert_eq!(files(&repo)?.tries, 1);
    Ok(())
}

fn broken_off() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let wrong = json!({"finding":"yes"});
    for tries in 1..=LOOKS_MAX {
        let (outcome, _) = work_as(&repo, Crew::new(&vec![wrong.clone(); 99], ""))?;
        assert_eq!(
            (outcome, files(&repo)?.tries),
            (Outcome::Interrupted, tries)
        );
        at_once(&repo)?;
    }
    assert_eq!(files(&repo)?.outcome, Some(Outcome::Interrupted));
    Ok(())
}

fn gone() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunt = found("first way", sample(Runtime::Bun).probe);
    let (outcome, _) = work(&repo, &[hunt], "wrong_behavior")?;
    assert_eq!(outcome, Outcome::Refuted);
    commit(&repo, "other.ts", None)?;
    let (_, crew) = work(&repo, &[], "")?;
    let steps = crew.steps();
    assert_eq!(steps, ["find", "find"], "the invariant is not found again");
    let told = &crew.asked[0].messages;
    assert!(told.contains("first way"), "not told what was turned down");
    let ends = ends(&repo, Kind::Files)?;
    assert_eq!(ends, [Some(Outcome::Stale), None]);
    let Body::Files(place) = files(&repo)?.body else {
        bail!("no files")
    };
    assert_eq!(place.files.len(), 1);
    assert_eq!(work(&repo, &[nothing()], "")?.0, Outcome::NoFinding);
    Ok(())
}

fn renewed() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let version = |file: &str| {
        let seen = repo.git(&["rev-parse", &format!("HEAD:{file}")])?;
        Ok::<_, anyhow::Error>(seen.trim().to_owned())
    };
    let before = version("range.ts")?;
    let newer = format!("{}\nexport const newer = 1\n", sample(Runtime::Bun).source);
    commit(&repo, "range.ts", Some(&newer))?;
    let (outcome, crew) = work(&repo, &[nothing()], "")?;
    assert_eq!(outcome, Outcome::NoFinding);
    assert!(crew.asked[0].messages.contains("export const newer"));
    let Body::Files(place) = files(&repo)?.body else {
        bail!("no files")
    };
    assert_ne!(version("range.ts")?, before);
    assert_eq!(place.read, Some(place.files.len()));
    for file in place.files {
        assert_eq!(
            file.oid,
            version(&file.path)?,
            "says it saw another version"
        );
    }
    Ok(())
}

fn cut_at_each_save() -> Result<()> {
    let probe = sample(Runtime::Bun).probe;
    let hunt = [found("upper bound", probe)];
    let lives = Vec::from_iter(0..CUTS);
    abreast(&lives, |&saves| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        pair::waiting(&repo, sample(Runtime::Bun))?;
        cut_off(&repo, saves)?;
        let first = work_as(&repo, Crew::new(&hunt, "supported"));
        assert!(first.is_err(), "not cut off after {saves}");
        revive(&repo)?;
        let left = &hunt[usize::from(is_answered(&repo, 1)?)..];
        let (outcome, _) = work(&repo, left, "supported")?;
        assert_eq!(outcome, Outcome::Ready, "lost after {saves}");
        let row = files(&repo)?;
        assert_eq!((row.state, row.tries), (Progress::Taken, 1));
        let [_, bug] = &listed(&repo, Kind::Bug)?[..] else {
            bail!("missing pair after {saves}")
        };
        assert_eq!((bug.parent, bug.bug()?.hunt), (Some(row.id), row.run));
        assert!(repo.unfinished()?.is_empty() && repo.working()?.is_empty());
        Ok(())
    })
    .map(drop)
}

fn not_to_be_resumed() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    killed(&repo)?;
    assert_eq!(files(&repo)?.state, Progress::Taken);
    repo.write("UPDATE next SET record = '{}'", [])?;
    let (outcome, crew) = work(&repo, &[], "")?;
    assert_eq!((outcome, crew.asked.len()), (Outcome::Interrupted, 0));
    let row = files(&repo)?;
    assert_eq!((row.state, row.tries), (Progress::Waiting, 0));
    at_once(&repo)?;
    assert_eq!(work(&repo, &[nothing()], "")?.0, Outcome::NoFinding);
    Ok(())
}

fn out_until_back() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let probe = sample(Runtime::Bun).probe;
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: Crew::new(&[found("upper bound", probe)], "supported"),
    };
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    let task = controller.pick(&mut held, team.models())?;
    let task = task.context("no work")?;
    let run = task.run;
    let ControlFlow::Continue(round) = controller.work(task, &mut team)? else {
        bail!("the find was lost")
    };
    let begun = repo.unfinished()?;
    assert_eq!(begun.first().map(|begun| begun.id), Some(run));
    let other = controller.pick(&mut held, team.models())?;
    assert!(other.is_none_or(|task| task.run != run), "handed out twice");
    held.insert(run, Some(round));
    let next = controller.pick(&mut held, team.models())?;
    assert_eq!(next.map(|task| task.run), Some(run), "forgot a begun case");
    Ok(())
}

fn turn_at(width: usize, hunting: usize, starts: u64) -> (Hunts, Option<symbiote_core::Stage>) {
    let places = Places {
        width,
        share: width,
        elsewhere: 0,
        hunting,
        asking: 0,
        turn: ordinary_turn(starts),
    };
    (Batch::default().hunts(places), places.turn)
}

fn only_new(repo: &Repo) -> Result<()> {
    let over = "UPDATE line SET state = 'done', outcome = 'no_finding'
        WHERE kind = 'files' AND state = 'waiting'";
    assert!(repo.write(over, [])? > 0);
    commit(repo, "new.ts", Some("export const fresh = 1\n"))?;
    assert!(repo.root.join("new.ts").is_file());
    Ok(())
}

fn led() -> Result<()> {
    use Action::{Judge, Prove, Repair};
    use symbiote_core::Severity::{Critical, High};
    for (harm, waits, (width, hunting, starts), is_new, is_hunt) in [
        (High, Judge, (8, 0, 0), false, false),
        (High, Repair, (8, 3, 0), false, false),
        (High, Repair, (8, 0, 0), false, true),
        (High, Repair, (8, 0, 0), true, true),
        (High, Repair, (8, 0, 3), false, true),
        (High, Repair, (8, 0, 7), false, false),
        (High, Repair, (1, 0, 3), false, true),
        (High, Repair, (1, 0, 7), false, false),
        (Critical, Repair, (8, 0, 0), false, false),
        (Critical, Repair, (8, 0, 3), false, false),
        (Critical, Repair, (8, 3, 7), false, false),
        (Critical, Repair, (8, 3, 0), false, false),
    ] {
        let case = sample(Runtime::Bun);
        let dir = tempdir()?;
        let repo = start(dir.path())?;
        let mut bug = resume::found(case, None)?;
        bug.claim.as_mut().context("no claim")?.severity = Some(harm);
        repo.add_row(&bug.draft())?;
        let mut team = Team {
            sandbox: Disposable::new(case)?,
            model: Crew::new(&[], "supported"),
        };
        let mut controller = Controller {
            repo: &repo,
            options: options(),
            emit: &mut |_| {},
        };
        let is_general = |rule: &Row| rule.added_by == symbiote_engine::line::SYMBIOTE;
        let mut held = Held::new();
        for step in [Prove, Judge].into_iter().filter(|step| *step < waits) {
            let task = controller
                .pick(&mut held, team.models())?
                .context("no work")?;
            let run = task.run;
            assert_eq!(repo.working()?[0].action, step);
            let ControlFlow::Continue(round) = controller.work(task, &mut team)? else {
                bail!("the proof was lost")
            };
            held.insert(run, Some(round));
        }
        let proven = *held.keys().next().context("no proof")?;
        assert_eq!(held.len(), 1);
        assert!(listed(&repo, Kind::Invariant)?.iter().all(is_general));
        if is_new {
            only_new(&repo)?;
        }
        pair::join(&repo, &held)?;
        assert!(harm != High || waits != Repair || repo.piles()?.piles[0].bugs.len() == 2);
        let (hunts, turn) = turn_at(width, hunting, starts);
        (controller.options.hunts, controller.options.turn) = (hunts, turn);
        let next = controller.pick(&mut held, team.models())?;
        let next = next.context("nothing waits")?;
        let action = repo.working()?[0].action;
        assert_eq!(next.run != proven, is_hunt, "{harm:?} at {hunts:?}");
        assert_eq!(action == waits, !is_hunt, "{action:?} at {hunts:?}");
        let is_find = action.stage() == symbiote_core::Stage::Find;
        assert!(!is_hunt || is_find, "{action:?}");
        controller.options.hunts_per_day = 0;
        let last = controller.pick(&mut held, team.models())?;
        let is_last = last.is_some_and(|last| last.run == proven);
        assert_eq!(is_last, is_hunt, "a place stays empty without a hunt");
    }
    Ok(())
}

fn undocumented() -> Result<()> {
    use Action::{Derive, Find, Hunt, Judge, Prove, Repair, Review, Verify};
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let mut hunts = vec![found("upper bound", sample(Runtime::Bun).probe)];
    hunts.resize(STARTS_MAX, nothing());
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: Crew::new(&hunts, "supported"),
    };
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let (mut held, mut steps) = (Held::new(), vec![]);
    while !steps.contains(&Find) || steps.last() != Some(&Hunt) {
        assert!(steps.len() < STARTS_MAX, "never got there: {steps:?}");
        pair::join(&repo, &held)?;
        let (hunts, turn) = turn_at(8, 0, steps.len() as u64);
        (controller.options.hunts, controller.options.turn) = (hunts, turn);
        let task = controller.pick(&mut held, team.models())?;
        let task = task.with_context(|| format!("stands still after {steps:?}"))?;
        let run = task.run;
        steps.push(repo.working()?[0].action);
        match controller.work(task, &mut OneFind(&mut team))? {
            ControlFlow::Continue(round) => drop(held.insert(run, Some(round))),
            ControlFlow::Break(ended) => {
                held.remove(&run);
                if ended.outcome == Outcome::Ready {
                    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
                }
            }
        }
    }
    let order = [Hunt, Prove, Judge, Repair, Verify, Review, Derive, Find];
    let order = order.map(|step| steps.iter().position(|one| *one == step));
    assert!(order.iter().all(Option::is_some), "left out: {steps:?}");
    assert!(order.is_sorted(), "out of order: {steps:?}");
    assert!(repo.discover(None)?.documents().is_empty(), "a document");
    let projects = listed(&repo, Kind::Project)?;
    assert_eq!(projects.len(), 1);
    let Body::Project(document) = &projects[0].body else {
        bail!("missing project")
    };
    assert_eq!(document.path, ".", "a document");
    assert_eq!(projects[0].outcome, Some(Outcome::NoFinding));
    assert_eq!(ends(&repo, Kind::Bug)?, [Some(Outcome::Landed); 2]);
    let run = repo.inspect(repo.last_run()?, false)?;
    let rows = repo.above(run["run"]["row"].as_u64().context("no row")?)?;
    let Body::Invariant(rule) = &rows[1].body else {
        bail!("searched without a rule")
    };
    assert_ne!(rows[1].added_by, symbiote_engine::line::SYMBIOTE);
    assert!(rule.book.is_none() && rule.action.is_none());
    Ok(())
}

fn unsaid() -> Result<()> {
    use symbiote_core::Severity::{Critical, High};
    for severity in [High, Critical] {
        changed_rule(severity)?;
    }
    Ok(())
}

fn changed_rule(severity: symbiote_core::Severity) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let probe = sample(Runtime::Bun).probe;
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: Crew::new(&[found("upper bound", probe)], "supported"),
    };
    team.model.severity = Some(severity);
    let mut controller = Controller {
        repo: &repo,
        options: options(),
        emit: &mut |_| {},
    };
    let mut held = Held::new();
    while listed(&repo, Kind::Fix)?.is_empty() {
        pair::join(&repo, &held)?;
        let task = controller.pick(&mut held, team.models())?;
        let task = task.context("no work")?;
        let id = task.run;
        match controller.work(task, &mut OneFind(&mut team))? {
            ControlFlow::Continue(round) => drop(held.insert(id, Some(round))),
            ControlFlow::Break(run) => {
                held.remove(&id);
                assert_eq!(run.outcome, Outcome::Written, "ended without a fix");
            }
        }
    }
    let later = "UPDATE line SET after_ms = 1 << 52 WHERE kind = 'fix' AND state = 'waiting'";
    assert_eq!(repo.write(later, [])?, 1);
    commit(&repo, SPEC, Some(&MODULE.replace("<= limit", "< limit")))?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["derive"]);
    let row = files(&repo)?;
    let rule = repo.above(row.id)?.remove(1);
    assert_eq!(rule.outcome, Some(Outcome::Stale));
    at_once(&repo)?;
    let (end, _) = work(&repo, &[], "supported")?;
    if severity != symbiote_core::Severity::Critical {
        assert_eq!(end, Outcome::Stale);
        assert_eq!(listed(&repo, Kind::Bug)?.len(), 2);
        assert!(repo.approvals()?.is_empty());
        return Ok(());
    }
    assert_eq!(end, Outcome::Ready);
    let run = repo.approvals()?[0].run.context("no fix")?;
    assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
    assert_eq!(ends(&repo, Kind::Bug)?, [Some(Outcome::Landed)]);
    Ok(())
}

fn unreadable() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    report(&repo, "a limit is not kept", None, None)?;
    let broken = "UPDATE line SET body = json_set(body, '$.other', 1), tries = 2, takes = 2
        WHERE kind = 'bug'";
    assert_eq!(repo.write(broken, [])?, 1);
    let sql = "SELECT json_array(misses, outcome, after_ms) FROM line WHERE kind = 'bug'";
    for misses in 1..=LOOKS_MAX {
        let now = symbiote_engine::now_ms()?;
        let (outcome, _) = work(&repo, &[nothing()], "")?;
        assert_eq!(outcome, Outcome::NoFinding, "one row stopped the others");
        let row = repo.read::<(u32, Option<Outcome>, u64)>(sql, [])?;
        let end = (misses == LOOKS_MAX).then_some(Outcome::Interrupted);
        assert_eq!((row[0].0, row[0].1), (misses % LOOKS_MAX, end));
        assert!(due_again(misses, now) <= Some(row[0].2), "did not rest");
        at_once(&repo)?;
    }
    Ok(())
}

fn stuck() -> Result<()> {
    let lives = [&[1][..], &[1, 2, 1]];
    abreast(&lives, |&cut_offs| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        repo.write(STUCK, [])?;
        let hunts = [found("upper bound", sample(Runtime::Bun).probe), nothing()];
        for (nr, cut_offs) in cut_offs.iter().enumerate() {
            let now = symbiote_engine::now_ms()?;
            let (outcome, crew) = work(&repo, &hunts[nr.min(1)..], "supported")?;
            assert_eq!(outcome, Outcome::NoFinding, "one case stopped the others");
            assert!(!crew.steps().contains(&"judge"));
            let left = repo.unfinished()?;
            let left = left.first().context("lost a case")?;
            assert_eq!(left.cut_offs, *cut_offs, "a failed pick is no try");
            assert!(left.after_ms > now, "did not rest");
            at_once(&repo)?;
        }
        let hunt = files(&repo)?.run.context("nobody has the files")?;
        let is_over = !repo.inspect(hunt + 1, false)?["outcome"].is_null();
        assert_eq!(is_over, cut_offs.len() == 3, "given up at the wrong time");
        repo.write("DROP TRIGGER stuck", [])?;
        assert_eq!(work(&repo, &[], "supported")?.0, Outcome::Ready);
        let bugs = listed(&repo, Kind::Bug)?;
        assert_eq!(bugs.len(), 2, "lost a bug");
        assert_eq!(bugs[0].bug()?.hunt, Some(hunt));
        Ok(())
    })
    .map(drop)
}

fn out_of_reach() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunts = [found("upper bound", sample(Runtime::Bun).probe)];
    work(&repo, &hunts, "incomplete")?;
    let row = files(&repo)?;
    let moved = "UPDATE line SET body = json_set(body, '$.runtime', 'node')
        WHERE kind = 'bug' AND parent IS NOT NULL";
    assert_eq!((row.state, repo.write(moved, [])?), (Progress::Taken, 1));
    for _ in 0..2 {
        assert_eq!(work(&repo, &[nothing()], "")?.0, Outcome::NoFinding);
    }
    let ended = [Outcome::Stale, Outcome::Rejected].map(Some);
    assert_eq!(ends(&repo, Kind::Bug)?, ended);
    let looked = files(&repo)?;
    assert_eq!((looked.id, looked.tries), (row.id, row.tries + 1));
    assert_eq!(
        looked.outcome,
        Some(Outcome::NoFinding),
        "never looked again"
    );
    Ok(())
}

fn another_time() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    for file in ["build.zig", "main.zig"] {
        commit(&repo, file, Some("const limit = 1;\n"))?;
    }
    let known = resume::found(sample(Runtime::Bun), None)?;
    for claim in [known.claim.clone(), None] {
        let bug = Bug {
            runtime: Some(Runtime::Zig),
            claim,
            ..known.clone()
        };
        repo.add_row(&Draft {
            words: format!("Another language, {}", bug.claim.is_some()),
            body: Body::Bug(bug),
            added_by: AGENT.into(),
            ..known.clone().draft()
        })?;
    }
    let now = symbiote_engine::now_ms()?;
    assert_eq!(work(&repo, &[nothing()], "")?.0, Outcome::NoFinding);
    let sql = "SELECT json_array(state, misses, after_ms) FROM line WHERE kind = 'bug'";
    let rows = repo.read::<(Progress, u32, u64)>(sql, [])?;
    assert_eq!(rows.len(), 2);
    for (state, misses, after_ms) in rows {
        assert_eq!((state, misses), (Progress::Waiting, 0), "given up");
        assert!(after_ms > now, "stood in the way of the others");
    }
    Ok(())
}

fn seated() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let row = files(&repo)?;
    let find = resume::found(sample(Runtime::Bun), None)?;
    let bug = |parent: u64| Draft {
        parent: Some(parent),
        words: format!("break {parent}"),
        body: Body::Bug(find.clone()),
        added_by: row.added_by.clone(),
        run: None,
    };
    let more = |at: usize| {
        let Body::Files(mut place) = row.body.clone() else {
            bail!("no files")
        };
        place.files.truncate(1);
        place.files[0].oid = format!("{at:040}");
        let draft = Draft {
            parent: row.parent,
            words: row.words.clone(),
            body: Body::Files(place),
            added_by: row.added_by.clone(),
            run: None,
        };
        repo.add_row(&draft)
    };
    let seats = 6 * symbiote_engine::places()?.div_ceil(8);
    let rows = (0..seats).map(more).collect::<Result<Vec<_>>>()?;
    for row in &rows {
        hold(&repo, *row, Action::Hunt)?;
    }
    let now = symbiote_engine::now_ms()?;
    assert_eq!(repo.offered(now)?[0].id, row.id, "an idle hunt place");
    let bug = repo.add_row(&bug(rows[0]))?;
    let ended =
        "UPDATE stage SET record = json_set(record, '$.duration_ms', 1) WHERE run = 90 + ?1";
    assert_eq!(repo.write(ended, [rows[0]])?, 1);
    let offered: Vec<_> = repo.offered(now)?.iter().map(|row| row.id).collect();
    assert_eq!(
        offered[..2],
        [bug, row.id],
        "a find that waits holds a seat"
    );
    Ok(())
}

fn learnt() -> Result<()> {
    let lives = [false, true];
    abreast(&lives, |&is_standing| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        let mut hunt = found("another promise", sample(Runtime::Bun).probe);
        hunt["finding"]["breaks_invariant"] = json!(is_standing);
        if is_standing {
            let others = "UPDATE line SET state = 'done', outcome = 'written' WHERE kind = 'files'
                AND (added_by <> 'symbiote' OR body ->> '$.files[0].path' <> 'range.ts')";
            assert!(repo.write(others, [])? > 1);
        }
        let (outcome, crew) = work(&repo, &[hunt], "supported")?;
        assert_eq!(outcome, Outcome::Ready);
        let writer = crew.asked.iter().rfind(|call| call.step == "repair");
        assert!(ends(&repo, Kind::Behaviour)?.is_empty(), "learnt too early");
        let run = listed(&repo, Kind::Bug)?[0].run.context("no run")?;
        assert_eq!(repo.land_run(run)?.outcome, Outcome::Landed);
        let rules = listed(&repo, Kind::Behaviour)?;
        let [other, rule] = &rules[..] else {
            bail!("expected a rule per bug, got {rules:?}");
        };
        assert_eq!(other.parent, Some(listed(&repo, Kind::Bug)?[1].id));
        let done = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
        assert_eq!(repo.write(done, [other.id])?, 1);
        let bug = &listed(&repo, Kind::Bug)?[0];
        let from = (rule.parent, rule.run, &*rule.words, Some(&rule.added_by));
        let writer = writer.map(|call| &call.model);
        assert_eq!(from, (Some(bug.id), Some(run), LEARNT, writer));
        assert_eq!(bug.parent.is_some(), is_standing);
        let over = "UPDATE line SET state = 'done', outcome = 'written' WHERE kind = 'files'";
        assert!(repo.write(over, [])? > 1);
        let beside = repo.git(&["show", "HEAD:range.ts"])?;
        assert!(beside.contains(code()), "{beside}");
        let probe = PASSING.replace("toBe(1)", "toBe(2)");
        let hunt = [found("lower bound", &probe)];
        for (step, from, hunts, judges) in [
            ("derive", "another promise", &[][..], 0),
            ("derive", SPEC, &[], 0),
            ("find", "another promise", &[], 0),
            ("hunt", "another promise", &hunt, 4),
        ] {
            let (_, crew) = work(&repo, hunts, "wrong code")?;
            assert_eq!(crew.steps()[0], step);
            let judged = crew.asked.iter().filter(|call| call.step == "judge");
            assert_eq!(judged.count(), judges, "the code spoke against its rule");
            let told = &crew.asked[0].messages;
            for words in [LEARNT, from, "range.ts"] {
                assert!(told.contains(words), "{step} without {words}");
            }
            let is_old = told.contains("It clamps.") && step != "hunt";
            assert!(!is_old, "{step} was told of the files where it was found");
            if step == "derive" {
                repo.write(over, [])?;
            }
        }
        Ok(())
    })
    .map(drop)
}
