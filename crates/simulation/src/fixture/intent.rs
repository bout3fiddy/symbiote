use super::*;
use crate::fuse::{self, Cut, SAVES_MAX};
use rebase::{charges::Paid, crash::TABLES};
use std::collections::BTreeSet;
use symbiote_core::Severity;
use symbiote_core::intent;
use symbiote_core::knobs::KNOBS;
use symbiote_core::line::{Kind, STANDING, due_again};
use symbiote_engine::line::{AGENT, Body, Draft, Progress, Row, SYMBIOTE};
use symbiote_engine::{BudgetStop, Bug};
use symbiote_providers::boundless::{decode, encode};
use symbiote_providers::catalog::{DEEPSEEK, MODELS};

pub(super) const GUIDE: &str = "docs/upper-limit.md";
pub(super) const SPEC: &str = "formal/UpperLimit.tla";
const PROMISE: &str = "A number never gets past\nthe limit somebody has set";
const LATER: &str = "Limits stay as they are after a restart";
pub(super) const TEXT: &str =
    "# Limits\n\nA number **never** gets past\nthe limit somebody has set.\n";
pub(super) const MODULE: &str = "---- MODULE UpperLimit ----\nTypes == shown \\in Nat\n\
    NeverAbove == shown <= limit\nSettles == <>[](shown = limit)\n====\n";
pub(super) const CHECKED_BY: &str = "SPECIFICATION Spec \\* PROPERTY Old\nCONSTANTS\n\
    \x20 Slow = FALSE\nINVARIANTS Types (* INVARIANT\n Gone *) NeverAbove\nPROPERTY Settles\n";
const HOW: &str = "The number comes in, is clamped once, and is shown.";
const LONG_LINES: usize = 400;

pub(super) type Answers = fn(&str, usize, &Value) -> Value;
pub(super) type Asked = Vec<(&'static str, Value)>;

pub(super) fn replay() -> Result<()> {
    strict();
    parts(&[
        walked,
        without_files,
        in_reach,
        in_parts,
        renewed,
        in_turn,
        late,
        unchecked,
        helped,
        meanwhile,
        declined,
        read_twice,
        asked_on,
        moved,
        unreadable,
        mended,
        counted,
        many,
        namesakes,
        empty,
        lost_hunt,
        put_off,
        paused,
        cut_at_each_save,
        told_first,
        rested,
    ])
}

type Changes<'a> = &'a [(&'a str, Option<&'a str>)];

struct Writer<'a> {
    asked: Asked,
    answers: Answers,
    meanwhile: Option<&'a dyn Fn() -> Result<()>>,
}

fn writer<'a>(answers: Answers) -> Writer<'a> {
    Writer {
        asked: vec![],
        answers,
        meanwhile: None,
    }
}

pub(super) fn controller<'a>(repo: &'a Repo, emit: &'a mut dyn FnMut(Event)) -> Controller<'a> {
    Controller {
        repo,
        options: options(),
        emit,
    }
}

impl Model for Writer<'_> {
    fn complete(&mut self, input: Request<'_>) -> Result<Response> {
        let request = encode(input)?;
        let stage: Value = serde_json::from_str(stage_text(&request))?;
        let told = stage["instructions"].as_str().context("untold")?;
        let step = [
            ("behaviours\":[", "read"),
            ("invariants\":[", "derive"),
            ("answers\":[", "covered"),
            ("why nothing fits", "find"),
        ];
        let step = step.iter().find(|(mark, _)| told.contains(mark));
        let step = step.map_or("hunt", |(_, step)| *step);
        if step == "derive" {
            assert!(told.contains("regardless of likelihood"));
            assert!(told.contains("irreversible loss or an outage for everyone"));
        }
        let tries = self.asked.iter().filter(|(known, _)| *known == step);
        let mut told = stage["request"].clone();
        let passage = request["messages"][1]["content"].as_str().unwrap_or("");
        if let (Some(told), Ok(Value::Object(mut passage))) =
            (told.as_object_mut(), serde_json::from_str(passage))
        {
            told.extend(passage.remove_entry("text"));
        }
        let tries = tries.count();
        let answer = by_rule(&told, |told| (self.answers)(step, tries, told));
        self.meanwhile.take().map_or(Ok(()), |change| change())?;
        assert_ne!(request["tool_choice"], "none", "{step} without a copy");
        self.asked.push((step, request.clone()));
        if answer == "paused" {
            return Err(BudgetStop("paused").into());
        }
        if answer == "lost" {
            return Err(BudgetStop::LOST.into());
        }
        ensure!(answer != "offline", "model unavailable");
        decode(input.profile, response(answer))
    }
}

pub(super) fn answers(step: &str, _: usize, request: &Value) -> Value {
    let is_promise = request["behaviour"].is_string();
    match step {
        "read" => json!({"behaviours":[{"words":"Nobody sees a number above the limit.",
            "quote":"a number **NEVER** gets past the limit"}]}),
        "derive" if request["sentences"].is_u64() => json!({"invariants":[]}),
        "derive" if is_promise => json!({"invariants":[
            {"words":"Two limits at once keep the lower one.","harm":"medium","security":true},
            {"words":"A new limit counts for the next number.","harm":"low"}]}),
        "derive" => {
            let rule = json!({"words":"A shown number is never above its limit.",
                "formula":"NeverAbove","harm":"high"});
            let checks = request["checks"].as_array().map_or(&[][..], Vec::as_slice);
            let (rules, others): (Vec<_>, Vec<_>) =
                checks.iter().partition(|name| **name == "NeverAbove");
            json!({"invariants":vec![rule; rules.len()], "left_out":left_out(&others)})
        }
        "find" => json!({"how":HOW,"files":[{"path":"range.ts","why":"It clamps."},
            {"path":"./other.ts","why":"It hands the number on."}]}),
        _ => json!({"finding":null,"covered":"nothing"}),
    }
}

pub(super) fn by_rule(request: &Value, answer: impl Fn(&Value) -> Value) -> Value {
    let Some(rules) = request["rules"].as_array() else {
        return answer(request);
    };
    let mut all = vec![];
    for (at, rule) in rules.iter().enumerate() {
        let mut said = answer(&told_of(request, at));
        if !said.is_object() {
            return said;
        }
        let ways = match said["places"].take() {
            Value::Array(ways) => ways,
            _ => vec![said],
        };
        for mut way in ways {
            way["row"] = rule["row"].clone();
            all.push(way);
        }
    }
    json!({"rules":all})
}

fn told_of(request: &Value, at: usize) -> Value {
    let mut told = request.clone();
    if let (Some(told), Value::Object(rule)) = (told.as_object_mut(), &request["rules"][at]) {
        told.extend(rule.clone());
    }
    told
}

pub(super) fn commit(repo: &Repo, path: &str, text: Option<&str>) -> Result<()> {
    let file = repo.root.join(path);
    match text {
        Some(text) => {
            fs::create_dir_all(file.parent().context("folder")?)?;
            fs::write(file, text)?;
        }
        None => fs::remove_file(file)?,
    }
    repo.git(&["add", "-A", "--", path])?;
    repo.git(&["-c", "commit.gpgSign=false", "commit", "-qm", "documents"])?;
    Ok(())
}

pub(super) fn start(root: &Path) -> Result<Repo> {
    let repo = sources(root)?;
    learn(&repo)?;
    let rules = repo.rows(Some(Kind::Invariant), None)?;
    let ids: Vec<_> = rules.iter().map(|rule| rule.id).collect();
    assert_eq!(ids.len(), STANDING.len());
    repo.mark(&ids, Some(Severity::Low), None, None)?;
    Ok(repo)
}

pub(super) fn sources(root: &Path) -> Result<Repo> {
    let repo = init(root, sample(Runtime::Bun))?;
    let other = "import { clampToMaximum } from './range'\n\
        export const shown = (n: number) => clampToMaximum(n, 9)\n";
    commit(&repo, "other.ts", Some(other))?;
    Ok(repo)
}

pub(super) fn project(root: &Path) -> Result<Repo> {
    documents(start(root)?)
}

pub(super) fn documents(repo: Repo) -> Result<Repo> {
    commit(&repo, "formal/UpperLimit.cfg", Some(CHECKED_BY))?;
    commit(&repo, SPEC, Some(MODULE))?;
    commit(&repo, GUIDE, Some(TEXT))?;
    Ok(repo)
}

fn left_out(names: &[&Value]) -> Value {
    let why = |name| json!({"name":name,"why":"types"});
    names.iter().map(why).collect()
}

pub(super) fn round(repo: &Repo, answers: Answers) -> Result<(Outcome, Asked)> {
    let (outcome, asked) = tried(repo, answers)?;
    Ok((outcome?, asked))
}

pub(super) fn tried(repo: &Repo, answers: Answers) -> Result<(Result<Outcome>, Asked)> {
    tried_during(repo, answers, &|| Ok(()))
}

fn tried_while(
    repo: &Repo,
    answers: Answers,
    changes: Changes<'_>,
) -> Result<(Result<Outcome>, Asked)> {
    let change = |(path, text): &(&str, Option<&str>)| commit(repo, path, *text);
    tried_during(repo, answers, &|| changes.iter().try_for_each(change))
}

pub(super) fn tried_during(
    repo: &Repo,
    answers: Answers,
    meanwhile: &dyn Fn() -> Result<()>,
) -> Result<(Result<Outcome>, Asked)> {
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: Writer {
            meanwhile: Some(meanwhile),
            ..writer(answers)
        },
    };
    let run = controller(repo, &mut |_| {}).round(&mut team);
    let outcome = run.and_then(|run| Ok(run.context("no work")?.outcome));
    Ok((outcome, team.model.asked))
}

fn rows(repo: &Repo, kind: Option<Kind>) -> Result<Vec<Row>> {
    let mut rows = repo.rows(kind, None)?;
    rows.retain(|row| STANDING.iter().all(|(_, words)| row.words != *words));
    Ok(rows)
}

pub(super) fn listed(repo: &Repo, kind: Kind) -> Result<Vec<Row>> {
    let mut rows = rows(repo, Some(kind))?;
    rows.reverse();
    Ok(rows)
}

fn waiting(repo: &Repo) -> Result<usize> {
    let rows = rows(repo, None)?;
    Ok(rows
        .iter()
        .filter(|row| row.state == Progress::Waiting)
        .count())
}

pub(super) fn request(asked: &(&str, Value)) -> Result<Value> {
    let stage: Value = serde_json::from_str(stage_text(&asked.1))?;
    Ok(told_of(&stage["request"], 0))
}

pub(super) fn quarters(repo: &Repo, job: &str) -> Result<[u64; 3]> {
    let report = repo.report(50)?;
    let models = report["standings"][job]
        .as_object()
        .context("nobody tried")?;
    let of = |path: &str| {
        let counts = models
            .values()
            .filter_map(|row| row.pointer(path)?.as_f64());
        (counts.sum::<f64>() * 4.0).round() as u64
    };
    Ok(["/unsound/tries", "/sound/right", "/open"].map(of))
}

fn without_files() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    repo.write("DROP INDEX IF EXISTS line_hunt", [])?;
    let plan = "EXPLAIN QUERY PLAN SELECT json_quote(parent) FROM line
        WHERE kind = 'bug' AND body ->> '$.hunt' = ?1";
    let detail: String = repo
        .store()
        .change(|db| Ok(db.query_row(plan, [1], |row| row.get(3))?))?;
    assert!(
        detail.contains("line_hunt") && detail.contains("<expr>=?"),
        "{detail}"
    );
    let extra = "INSERT INTO line (kind, words, body, same, added_by, state, outcome)
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i <= ?1)
        SELECT 'bug', 'past', json_object('hunt', 1), i, 'agent', 'done', 'stale' FROM n";
    let count = 5_usize;
    let past = || {
        assert_eq!(repo.write(extra, [count])?, count + 1);
        Ok(())
    };
    let (end, asked) = tried_during(&repo, answers, &past)?;
    assert_eq!(asked[0].0, "derive");
    assert_eq!(end?, Outcome::Written);
    Ok(())
}

fn walked() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let mut seen = vec![];
    let steps = [
        "derive", "read", "derive", "derive", "find", "hunt", "find", "hunt",
    ];
    for (at, step) in steps.into_iter().enumerate() {
        let (outcome, asked) = round(&repo, answers)?;
        let [(name, _)] = &asked[..] else {
            bail!("{} calls for {step}", asked.len())
        };
        let is_empty = step == "hunt" || at == 3;
        let end = [Outcome::Written, Outcome::NoFinding][usize::from(is_empty)];
        assert_eq!((*name, outcome), (step, end));
        if at == 5 {
            repo.mark(
                &[listed(&repo, Kind::Invariant)?[0].id],
                Some(Severity::Low),
                None,
                None,
            )?;
        }
        seen.extend(asked);
    }
    assert_eq!(repo.hunts_today()?, 2, "took a round of the day");
    let version = &repo.inspect(1, false)?["knobs"]["derive_version"];
    assert_eq!(version, &json!(KNOBS.derive_version), "which instructions?");
    for (job, ends) in [
        ("read", [0, 0, 1]),
        ("derive", [0, 3, 4]),
        ("find", [0, 0, 3]),
    ] {
        assert_eq!(quarters(&repo, job)?, ends, "{job}");
    }
    let passage: Value = serde_json::from_str(
        seen[0].1["messages"][1]["content"]
            .as_str()
            .context("no text")?,
    )?;
    let text = passage["text"].as_str().context("no text")?;
    assert_eq!(passage["document"], SPEC);
    assert!(text.starts_with(MODULE) && text.ends_with(CHECKED_BY));
    assert_eq!(request(&seen[1])?["known"], json!([]));
    let known = "A shown number is never above its limit. (NeverAbove in formal/UpperLimit.tla)";
    assert_eq!(request(&seen[2])?["known"], json!([known]));
    let told = request(&seen[6])?;
    assert_eq!(told["invariant"], "Two limits at once keep the lower one.");
    assert_eq!(
        (&told["source"], &told["harm"]),
        (&json!(GUIDE), &json!("medium"))
    );
    written(&repo)?;
    let (outcome, asked) = round(&repo, answers)?;
    assert_eq!((asked[0].0, outcome), ("hunt", Outcome::NoFinding));
    let count = rows(&repo, None)?.len();
    commit(&repo, "third.ts", Some("export const third = 3\n"))?;
    learn(&repo)?;
    assert_eq!(rows(&repo, None)?.len(), count, "one version, two rows");
    round(&repo, answers)?;
    assert_eq!(repo.hunts_today()?, 4);
    Ok(())
}

fn in_reach() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let policy = json!({"max_files":6,"include":["src"],"retain_regression":true,
        "references":["formal","src/simulation/","src"],
        "exclude":["formal","src/docs/","src/simulation","site"]});
    let kept = repo.root.join(".git/policy.json");
    fs::write(&kept, policy.to_string())?;
    repo.policy(Some(&kept))?;
    let code = "export { clampToMaximum } from '../range'\n";
    for (path, text) in [
        ("formal/notes.md", TEXT),
        ("src/limit.ts", code),
        ("src/simulation/notes.md", TEXT),
        ("src/simulation/world.ts", code),
        ("src/docs/hidden.md", TEXT),
        ("src/docs/hidden.test.ts", code),
        ("site/index.md", TEXT),
    ] {
        commit(&repo, path, Some(text))?;
    }
    let inventory = repo.discover(None)?;
    let found = inventory.documents();
    let plan = repo.plan_for_target(inventory, Runtime::Bun, "src/limit.ts", None, None)?;
    cited(&repo, &plan)?;
    let read: Vec<_> = found.keys().map(String::as_str).collect();
    let open = [GUIDE, SPEC, "formal/notes.md", "src/simulation/notes.md"];
    assert_eq!(read, open);
    assert!(found[SPEC].contains('+'), "read without its configuration");
    let named: Answers = |step, tries, request| {
        let named = ["src/limit.ts", SPEC, "src/simulation/world.ts"];
        let named = named.map(|path| json!({"path":path,"why":"It clamps."}));
        match step {
            "find" => json!({"how":HOW,"files":named}),
            _ => answers(step, tries, request),
        }
    };
    let (_, mut asked) = round(&repo, named)?;
    assert_eq!(asked[0].0, "derive");
    for _ in 0..8 {
        if asked[0].0 != "find" {
            asked = round(&repo, named)?.1;
        }
    }
    let told = asked[1].1.to_string();
    for path in [SPEC, "src/simulation/world.ts"] {
        assert!(
            told.contains(&format!("{path} is no production code")),
            "{told}"
        );
    }
    let Body::Files(place) = &listed(&repo, Kind::Files)?[0].body else {
        bail!("no files")
    };
    let paths: Vec<_> = place.files.iter().map(|file| &*file.path).collect();
    assert_eq!(paths, ["src/limit.ts"]);
    Ok(())
}

fn cited(repo: &Repo, plan: &Plan) -> Result<()> {
    let case = sample(Runtime::Bun);
    let Step::Repair(mut proof) = desk::proven(case) else {
        unreachable!()
    };
    proof.claim.fix = Some("src/docs/hidden.md:1 src/simulation/world.ts:1".into());
    let mut team = Team {
        sandbox: Disposable::new(case)?,
        model: writer(|_, _, _| {
            edits(&[["src/limit.ts", "clampToMaximum", "clampToMaximum as limit"]])
        }),
    };
    let snapshot = repo.snapshot(plan)?;
    team.execute(&Step::Repair(proof), plan, &snapshot, &mut Sheet::default())?;
    let request = merge_payload(&team.model.asked[0].1)?;
    let places = request["places"].as_array().context("missing citations")?;
    assert_eq!(places.len(), 1, "{places:?}");
    assert_eq!(places[0]["path"], "src/simulation/world.ts");
    let hidden = |path: &String| path.starts_with("src/docs/");
    assert!(!plan.context.iter().any(hidden));
    assert!(!plan.hardening.contains_key("src/docs/hidden.test.ts"));
    assert!(!plan.editable.contains_key("src/simulation/world.ts"));
    Ok(())
}

fn written(repo: &Repo) -> Result<()> {
    let rules = listed(repo, Kind::Invariant)?;
    assert!(matches!(&rules[1].body, Body::Invariant(rule) if rule.security));
    assert!(matches!(&rules[2].body, Body::Invariant(rule) if !rule.security));
    let [spec, guide, _] = &listed(repo, Kind::Project)?[..] else {
        bail!("not one row per document")
    };
    assert_eq!((&*spec.words, &*guide.words), (SPEC, GUIDE));
    let Body::Project(document) = &guide.body else {
        bail!("no document")
    };
    assert_eq!((&*document.path, document.part), (GUIDE, 0));
    let files = listed(repo, Kind::Files)?;
    let finders: BTreeSet<_> = files.iter().map(|row| &row.added_by).collect();
    assert_eq!(
        (files.len(), finders.len()),
        (3, 2),
        "one search for each rule"
    );
    let above = repo.above(files[1].id)?;
    let above: Vec<_> = above.iter().map(|row| (&*row.words, row.outcome)).collect();
    let words = "Two limits at once keep the lower one.";
    assert_eq!(
        above,
        [
            (words, Some(Outcome::NoFinding)),
            (words, Some(Outcome::Written)),
            (
                "Nobody sees a number above the limit.",
                Some(Outcome::Written)
            ),
            (GUIDE, Some(Outcome::Written))
        ]
    );
    let Body::Files(place) = &files[0].body else {
        bail!("no files")
    };
    let paths: Vec<_> = place.files.iter().map(|file| &*file.path).collect();
    assert_eq!(paths, ["range.ts", "other.ts"]);
    for (id, row) in [(1, spec.id), (5, files[0].parent.context("no rule")?)] {
        let run = repo.inspect(id, false)?;
        assert_eq!(
            (&run["run"]["row"], &run["run"]["target"]),
            (&json!(row), &json!(SPEC))
        );
        let model = &run["stages"][0]["meter"]["model"];
        let below = repo
            .rows(None, None)?
            .into_iter()
            .find(|below| below.parent == Some(row));
        assert_eq!(json!(below.context("nothing below")?.added_by), *model);
        assert_ne!(*model, SYMBIOTE);
    }
    Ok(())
}

fn in_parts() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let line = |at| match at % 50 {
        0 => format!("## Chapter {at}\n"),
        at => format!("Line {at} says that nothing is lost, whatever happens.\n"),
    };
    let long: String = (0..LONG_LINES).map(line).collect();
    commit(&repo, GUIDE, Some(&long))?;
    let nothing: Answers = |_, _, _| json!({"behaviours":[],"finding":null});
    let mut text = String::new();
    let mut count = 0;
    while let (outcome, asked) = round(&repo, nothing)?
        && asked[0].0 == "read"
    {
        assert_eq!(outcome, Outcome::NoFinding);
        let passage = asked[0].1["messages"][1]["content"].as_str();
        let passage: Value = serde_json::from_str(passage.context("no text")?)?;
        let part = passage["text"].as_str().context("no text")?;
        assert!(part.starts_with("## Chapter"), "cut in the middle");
        assert!(part.len() <= 8192);
        text += part;
        count += 1;
    }
    assert_eq!(text, long);
    let rows = listed(&repo, Kind::Project)?;
    assert_eq!((rows.len(), waiting(&repo)?), (count, 0));
    assert_eq!(rows[1].words, "docs/upper-limit.md, part 2");
    Ok(())
}

fn two(step: &str, tries: usize, request: &Value) -> Value {
    let quote = request["quote"].as_str().unwrap_or_default();
    match step {
        "read" => json!({"behaviours":[
            {"words":"Nobody sees a number above the limit.","quote":PROMISE},
            {"words":"A restart keeps the limits.","quote":LATER}]}),
        "derive" => json!({"invariants":[
            {"words":format!("It holds that {quote}"),"harm":"high"}]}),
        _ => answers(step, tries, request),
    }
}

fn in_turn() -> Result<()> {
    for together in [false, true] {
        derive_two(together)?;
    }
    Ok(())
}

fn derive_two(together: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(&format!("{PROMISE}. {LATER}.\n")))?;
    assert_eq!(round(&repo, two)?.1[0].0, "read");
    let looks = "UPDATE line SET state = 'done', outcome = 'no_finding' WHERE kind = 'files'";
    assert!(repo.write(looks, [])? > 0);
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: writer(two),
    };
    let emit = &mut |_| {};
    let (mut controller, mut held) = (controller(&repo, emit), Held::new());
    let first = controller.pick(&mut held, team.models())?;
    let mut second = None;
    if together {
        second = controller.pick(&mut held, team.models())?;
    }
    let done = controller.work(first.context("no first task")?, &mut team)?;
    assert!(done.is_break());
    if !together {
        second = controller.pick(&mut held, team.models())?;
    }
    let done = controller.work(second.context("no second task")?, &mut team)?;
    assert!(done.is_break());
    assert_eq!(listed(&repo, Kind::Invariant)?.len(), 2);
    let quotes = [PROMISE.replace('\n', " "), LATER.to_owned()];
    let mut known = [json!([]), json!([])];
    if !together {
        known[1] = json!([format!("It holds that {}", quotes[0])]);
    }
    assert_eq!(team.model.asked.len(), 2);
    for (at, asked) in team.model.asked.iter().enumerate() {
        let told = request(asked)?;
        assert_eq!(told["quote"], quotes[at]);
        assert_eq!(told["others"], json!([quotes[1 - at]]));
        assert_eq!(told["known"], known[at], "not told the rules before it");
    }
    Ok(())
}

fn renewed() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let text = |last: &str| format!("# Limits\n\n{PROMISE}.\n\n{last}.\n");
    commit(&repo, GUIDE, Some(&text(LATER)))?;
    round(&repo, two)?;
    round(&repo, two)?;
    let ends = |kind| ends(&repo, kind);
    assert_eq!(waiting(&repo)?, 2, "one promise and one invariant");
    commit(&repo, GUIDE, Some(&text("Something else")))?;
    use Outcome::{NoFinding, Stale, Written};
    let nothing: Answers = |_, _, request| {
        assert_eq!(
            request["known"],
            json!(["Nobody sees a number above the limit."])
        );
        json!({"behaviours":[]})
    };
    assert_eq!(round(&repo, nothing)?.0, NoFinding);
    assert_eq!(ends(Kind::Behaviour)?, [Some(Written), Some(Stale)]);
    assert_eq!(ends(Kind::Project)?, [Some(Stale), Some(NoFinding)]);
    let (_, asked) = round(&repo, answers)?;
    assert_eq!(asked[0].0, "find", "the promise still stands");
    commit(&repo, GUIDE, Some(&text(LATER)))?;
    let (_, asked) = round(&repo, two)?;
    assert_eq!(asked[0].0, "read", "an old version came back unread");
    let ended = ends(Kind::Behaviour)?;
    assert_eq!(
        ended,
        [Some(Written), Some(Stale), None],
        "a promise came back"
    );
    round(&repo, two)?;
    assert_eq!(ends(Kind::Invariant)?, [Some(Written), None]);
    commit(&repo, GUIDE, None)?;
    let (_, asked) = round(&repo, answers)?;
    assert_eq!(asked[0].0, "hunt", "worked for a document that is gone");
    assert_eq!(ends(Kind::Invariant)?, [Some(Stale), Some(Stale)]);
    assert_eq!(ends(Kind::Files)?, [Some(Stale)]);
    assert_eq!(waiting(&repo)?, 0);
    Ok(())
}

pub(super) fn ends(repo: &Repo, kind: Kind) -> Result<Vec<Option<Outcome>>> {
    Ok(listed(repo, kind)?.iter().map(|row| row.outcome).collect())
}

fn promised(step: &str, tries: usize, request: &Value, quote: &str) -> Value {
    match step {
        "read" => json!({"behaviors":[{"words":"The limit holds.","quote":quote}]}),
        "derive" => json!({"invariants":[{"words":"A shown number is never above its limit.",
            "harm":"high"}]}),
        _ => answers(step, tries, request),
    }
}

fn late() -> Result<()> {
    use Outcome::{Stale, Written};
    const SECOND: &str = "No number above the limit, ever";
    const THIRD: &str = "Every number stays below the limit";
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let second: Answers = |step, tries, request| promised(step, tries, request, SECOND);
    let third: Answers = |step, tries, request| promised(step, tries, request, THIRD);
    let next = |answers| Ok::<_, anyhow::Error>(round(&repo, answers)?.1[0].0);
    commit(&repo, GUIDE, Some(TEXT))?;
    assert_eq!(next(answers)?, "read");
    let first = listed(&repo, Kind::Behaviour)?[0].id;
    let taken = "UPDATE line SET state = 'taken', run = 1 WHERE id = ?1";
    assert_eq!(repo.write(taken, [first])?, 1);
    commit(&repo, GUIDE, Some(SECOND))?;
    assert_eq!(next(second)?, "read");
    assert_eq!(ends(&repo, Kind::Behaviour)?, [None, None]);
    repo.add_row(&Draft {
        parent: Some(first),
        words: "It came late.".into(),
        body: Body::rule(None, Severity::High, vec![]),
        added_by: DEEPSEEK.into(),
        run: None,
    })?;
    let done = "UPDATE line SET state = 'done', outcome = 'written' WHERE id = ?1";
    assert_eq!(repo.write(done, [first])?, 1);
    assert_eq!(next(second)?, "derive");
    assert_eq!(ends(&repo, Kind::Behaviour)?, [Some(Stale), Some(Written)]);
    assert_eq!(ends(&repo, Kind::Invariant)?, [Some(Stale), None]);
    assert_eq!(ends(&repo, Kind::Project)?, [Some(Stale), Some(Written)]);
    assert_eq!(next(second)?, "find");
    commit(&repo, GUIDE, Some(THIRD))?;
    for step in ["read", "derive", "find"] {
        assert_eq!(next(third)?, step, "an edited promise is lost");
    }
    let stale = Some(Stale);
    assert_eq!(ends(&repo, Kind::Invariant)?, [stale, stale, Some(Written)]);
    assert_eq!(ends(&repo, Kind::Files)?, [stale, None]);
    Ok(())
}

fn unchecked() -> Result<()> {
    use Outcome::{Stale, Written};
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let next = || Ok::<_, anyhow::Error>(round(&repo, answers)?.1.remove(0));
    let by = "formal/UpperLimit.cfg";
    commit(&repo, by, Some(CHECKED_BY))?;
    commit(&repo, SPEC, Some(MODULE))?;
    assert_eq!(next()?.0, "derive");
    let told = request(&next()?)?;
    assert_eq!(told["formula"], "NeverAbove");
    assert_eq!(told["definition"], "NeverAbove == shown <= limit");
    commit(&repo, SPEC, Some(&MODULE.replace(" <= ", "\n  <=  ")))?;
    let (step, asked) = next()?;
    assert_eq!(
        (step, &request(&(step, asked))?["checks"]),
        ("derive", &json!(["Types", "Settles"]))
    );
    assert_eq!(ends(&repo, Kind::Invariant)?, [Some(Written)]);
    let other = CHECKED_BY.replace("NeverAbove", "\\* NeverAbove\n");
    let nothing: Answers = |step, _, request| {
        assert_eq!(
            (step, &request["checks"]),
            ("derive", &json!(["Types", "Settles"]))
        );
        let left_out = ["Types", "Settles"].map(|name| json!({"name":name,"why":"types"}));
        json!({"invariants":[],"left_out":left_out})
    };
    commit(&repo, by, Some(&other))?;
    assert_eq!(round(&repo, nothing)?.0, Outcome::NoFinding);
    assert_eq!(ends(&repo, Kind::Invariant)?, [Some(Stale)]);
    assert_eq!(ends(&repo, Kind::Files)?, [Some(Stale)]);
    commit(&repo, by, Some(CHECKED_BY))?;
    for step in ["derive", "find"] {
        assert_eq!(next()?.0, step, "a name came back");
    }
    commit(
        &repo,
        SPEC,
        Some(&MODULE.replace("<= limit", "<= limit + 1")),
    )?;
    let (step, asked) = next()?;
    assert_eq!(
        (step, &request(&(step, asked))?["checks"]),
        ("derive", &json!(["Types", "NeverAbove", "Settles"]))
    );
    let stale = Some(Stale);
    assert_eq!(ends(&repo, Kind::Invariant)?, [stale, stale, None]);
    Ok(())
}

fn helped() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let next = || Ok::<_, anyhow::Error>(round(&repo, answers)?.1.remove(0));
    let module = |most: &str, state: &str| {
        let helped = MODULE.replace("shown <= limit", "shown <= Most \\/ state = \"Off\"");
        let helped = helped.replace("Off", state);
        helped.replace(
            "Types ==",
            &format!("Most == {most}\nUnused == 1\nTypes =="),
        )
    };
    commit(&repo, "formal/UpperLimit.cfg", Some(CHECKED_BY))?;
    commit(&repo, SPEC, Some(&module("limit", "Off")))?;
    assert_eq!(next()?.0, "derive");
    let told = request(&next()?)?;
    let whole = "NeverAbove == shown <= Most \\/ state = \"Off\"\n\nMost == limit";
    assert_eq!(told["definition"], whole);
    let all = json!(["Types", "NeverAbove", "Settles"]);
    for (most, state) in [
        ("limit + 1", "Off"),
        ("limit + 1", "off"),
        ("limit + 1", "o ff"),
        ("limit + 1", "o  ff"),
    ] {
        commit(&repo, SPEC, Some(&module(most, state)))?;
        let asked = next()?;
        assert_eq!((asked.0, &request(&asked)?["checks"]), ("derive", &all));
    }
    let other = module("limit + 1", "o  ff").replace("Unused == 1", "Unused == 2");
    commit(&repo, SPEC, Some(&other))?;
    let asked = next()?;
    assert_eq!(asked.0, "derive");
    let rest = json!(["Types", "Settles"]);
    assert_eq!(request(&asked)?["checks"], rest, "another rule changed");
    assert_eq!(next()?.0, "find");
    commit(&repo, SPEC, Some(&module("limit + 2", "off")))?;
    assert_eq!(next()?.0, "derive");
    let limit = module("limit + 3", "off");
    let (outcome, asked) = tried_while(&repo, answers, &[(SPEC, Some(&limit))])?;
    assert_eq!((asked[0].0, outcome?), ("find", Outcome::NoFinding));
    let files = listed(&repo, Kind::Files)?.len();
    assert_eq!(files, 2, "files for an old rule");
    Ok(())
}

fn meanwhile() -> Result<()> {
    let lives = [
        ("Rewritten while somebody read it.", Outcome::NoFinding, 1),
        (&format!("{TEXT}\nMore.\n"), Outcome::Written, 0),
    ];
    abreast(&lives, |&(text, outcome, lost)| {
        let dir = tempdir()?;
        let repo = start(dir.path())?;
        commit(&repo, GUIDE, Some(TEXT))?;
        let (ended, asked) = tried_while(&repo, answers, &[(GUIDE, Some(text))])?;
        assert_eq!((asked[0].0, ended?), ("read", outcome));
        assert_eq!(listed(&repo, Kind::Behaviour)?.len(), 1 - lost);
        let note = format!("{GUIDE} changed meanwhile, {lost} of 1 left out.");
        assert_eq!(repo.inspect(1, false)?["covered"], note);
        Ok(())
    })?;
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    let renamed = [("docs/other.md", Some(TEXT)), (GUIDE, None)];
    let (ended, _) = tried_while(&repo, answers, &renamed)?;
    assert_eq!(ended?, Outcome::Written, "a new name lost the promise");
    let asked = round(&repo, answers)?.1;
    let source = &request(&asked[0])?["source"];
    assert_eq!((asked[0].0, source), ("derive", &json!("docs/other.md")));
    Ok(())
}

fn declined() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    assert_eq!(round(&repo, answers)?.1[0].0, "read");
    let sql = "UPDATE line SET state = 'done', outcome = 'declined' WHERE kind = 'behaviour'";
    assert_eq!(repo.write(sql, [])?, 1);
    let again: Answers = |step, tries, request| {
        let known = json!(["Nobody sees a number above the limit. (declined by a person)"]);
        assert_eq!((step, &request["known"]), ("read", &known));
        let mut answer = answers(step, tries, request);
        answer["behaviours"][0]["quote"] = json!("and nothing else is said about it");
        answer
    };
    commit(
        &repo,
        GUIDE,
        Some("Numbers have a limit, and nothing else is said about it."),
    )?;
    round(&repo, again)?;
    assert_eq!(ends(&repo, Kind::Behaviour)?, [Some(Outcome::Declined)]);
    assert_eq!(waiting(&repo)?, 0);
    Ok(())
}

fn read_twice() -> Result<()> {
    const WHY: &str = "The limit may be lowered while the number is on show.";
    let refuse: Answers = |step, tries, request| match step {
        "find" if request["definition"].is_string() => {
            let source = request["definition"].as_str().filter(|_| tries > 0);
            let source = source.unwrap_or("nobody wrote this");
            json!({"differs":WHY,"quotes":{"rule":request["invariant"],"source":source}})
        }
        _ => answers(step, tries, request),
    };
    let why = "The rule says “A shown number is never above its limit.”, \
        its source says “NeverAbove == shown <= limit”. "
        .to_owned()
        + WHY;
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    commit(&repo, GUIDE, None)?;
    for end in [Outcome::Stale, Outcome::Disputed] {
        let (_, asked) = round(&repo, refuse)?;
        let told = request(&asked[0])?;
        assert_eq!(
            (asked[0].0, &told["checks"][1]),
            ("derive", &json!("NeverAbove"))
        );
        let is_second = end == Outcome::Disputed;
        let known = json!([{"formula":"NeverAbove","why":why,
            "words":"A shown number is never above its limit."}]);
        assert_eq!(
            told["refused"],
            [Value::Null, known][usize::from(is_second)]
        );
        let (outcome, asked) = round(&repo, refuse)?;
        assert_eq!(
            (asked.len(), asked[0].0, outcome),
            (2, "find", Outcome::Written)
        );
        let rule = listed(&repo, Kind::Invariant)?.pop().context("no rule")?;
        assert_eq!((rule.outcome, wrong(&rule)), (Some(end), Some(&*why)));
        let run = repo.inspect(rule.run.context("no run")?, false)?;
        assert_eq!(run["covered"], why);
    }
    assert_eq!(round(&repo, refuse)?.1[0].0, "hunt", "a third sentence");
    let both: Answers = |step, tries, request| {
        let mut answer = answers(step, tries, request);
        answer["differs"] = json!("Nothing.");
        answer
    };
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    for _ in ["derive", "read", "derive", "derive", "find", "find"] {
        round(&repo, both)?;
    }
    let rules = listed(&repo, Kind::Invariant)?;
    assert!(rules.iter().all(|rule| wrong(rule).is_none()));
    Ok(())
}

fn wrong(rule: &Row) -> Option<&str> {
    match &rule.body {
        Body::Invariant(rule) => rule.wrong.as_deref(),
        _ => None,
    }
}

fn asked_on() -> Result<()> {
    let both: Answers = |step, tries, request| {
        let checks = request["checks"].as_array().map_or(&[][..], Vec::as_slice);
        let looks = ["looks", "looks again"][usize::from(request["refused"].is_array())];
        let rules = checks.iter().filter(|name| **name != "Types").map(|name| {
            let count = name.to_string().len();
            let words = format!("Whoever {looks} sees what holds, {count} letters.");
            json!({"words":words,"formula":name,"harm":"high"})
        });
        let rules: Vec<_> = rules.collect();
        let left_out = [json!({"name":"Types","why":"types"})];
        match step {
            "derive" => json!({"invariants":rules,"left_out":left_out}),
            _ => answers(step, tries, request),
        }
    };
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    commit(&repo, GUIDE, None)?;
    let next = |step: &str| -> Result<Value> {
        let (_, asked) = round(&repo, both)?;
        assert_eq!(asked[0].0, step);
        request(&asked[0])
    };
    next("derive")?;
    let rules = listed(&repo, Kind::Invariant)?;
    let [first, second] = &rules[..] else {
        bail!("{} rules", rules.len())
    };
    let ended = refuse(&repo, first.id, "  It may be lowered.\n", false)?;
    assert_eq!(
        (ended.outcome, wrong(&ended)),
        (Some(Outcome::Declined), Some("It may be lowered."))
    );
    let during = || refuse(&repo, second.id, "It may be raised.", false).map(drop);
    let (outcome, asked) = tried_during(&repo, both, &during)?;
    assert_eq!((asked[0].0, outcome?), ("derive", Outcome::Written));
    let told = request(&asked[0])?;
    assert_eq!(told["checks"], json!(["Types", "NeverAbove"]));
    let told = next("derive")?;
    assert_eq!(
        told["checks"],
        json!(["Types", "Settles"]),
        "nobody asks on"
    );
    assert_eq!(told["refused"][0]["why"], "It may be raised.");
    next("find")?;
    let place = listed(&repo, Kind::Files)?.pop().context("no files")?;
    let document = listed(&repo, Kind::Project)?[0].id;
    for (row, why) in [(document, "No."), (first.id, " "), (999, "No.")] {
        assert!(
            refuse(&repo, row, why, false).is_err(),
            "row {row} refused with {why:?}"
        );
    }
    let rule = place.parent.context("no rule")?;
    let ended = refuse(&repo, rule, "It was right before.", false)?;
    assert_eq!(ended.outcome, Some(Outcome::Declined));
    assert_eq!(ends(&repo, Kind::Files)?, [Some(Outcome::Stale)]);
    let older = "UPDATE line SET outcome = 'stale' WHERE id = ?1";
    assert_eq!(repo.write(older, [first.id])?, 1);
    let documents = repo.rows(Some(Kind::Project), None)?;
    let ended = refuse(&repo, first.id, "It may be lowered.", false)?;
    assert_eq!(ended.outcome, Some(Outcome::Declined));
    let still = repo.rows(Some(Kind::Project), None)?;
    assert_eq!(still, documents, "asked again for what was asked");
    Ok(())
}

fn moved() -> Result<()> {
    const OTHER: [&str; 3] = ["docs/other.md", "formal/Other.tla", "formal/Other.cfg"];
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let steps = |steps: &[&str]| -> Result<()> {
        for step in steps {
            assert_eq!(round(&repo, answers)?.1[0].0, *step);
        }
        Ok(())
    };
    steps(&["derive", "read", "derive", "derive", "find"])?;
    let count = repo.rows(None, None)?.len();
    for (path, text) in OTHER.into_iter().zip([TEXT, MODULE, CHECKED_BY]) {
        commit(&repo, path, Some(text))?;
    }
    for path in [GUIDE, SPEC, "formal/UpperLimit.cfg"] {
        commit(&repo, path, None)?;
    }
    steps(&["hunt"])?;
    assert_eq!(repo.rows(None, None)?.len(), count, "read again for a name");
    let (_, asked) = round(&repo, answers)?;
    let source = &request(&asked[0])?["source"];
    assert_eq!((asked[0].0, source), ("find", &json!(OTHER[0])));
    steps(&["hunt", "hunt"])?;
    for row in listed(&repo, Kind::Invariant)? {
        let above = repo.above(row.id)?;
        let Body::Project(document) = &above[above.len() - 1].body else {
            bail!("no document")
        };
        let source = match (&above[0].body, &above[1].body) {
            (Body::Invariant(rule), Body::Project(_)) => {
                let formula = rule.formula.as_ref();
                formula.map(|formula| (&formula.file, OTHER[1]))
            }
            (_, Body::Behaviour(promise)) => Some((&promise.source, OTHER[0])),
            _ => None,
        };
        let (source, other) = source.context("no source")?;
        assert_eq!((&**source, &*document.path), (other, other));
        assert_eq!(
            above[above.len() - 1].words,
            other,
            "the old name stands above"
        );
    }
    commit(&repo, GUIDE, Some(TEXT))?;
    steps(&["read"])?;
    let written = Some(Outcome::Written);
    assert_eq!(
        ends(&repo, Kind::Behaviour)?,
        [written],
        "written down twice"
    );
    commit(&repo, OTHER[0], None)?;
    steps(&["read", "derive"])?;
    let stale = Some(Outcome::Stale);
    assert_eq!(ends(&repo, Kind::Behaviour)?, [stale, written]);
    let promise = &listed(&repo, Kind::Behaviour)?[1];
    let Body::Behaviour(said) = &promise.body else {
        bail!("no promise")
    };
    let above = repo.above(promise.id)?;
    assert_eq!((&*said.source, &*above[1].words), (GUIDE, GUIDE));
    commit(&repo, GUIDE, None)?;
    steps(&["hunt"])?;
    let ends = ends(&repo, Kind::Behaviour)?;
    assert_eq!(ends, [stale, stale], "nobody says it");
    Ok(())
}

fn unreadable() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    assert_eq!(round(&repo, answers)?.1[0].0, "read");
    let sql = "UPDATE line SET body = json_set(body, '$.quote', 5) WHERE kind = 'behaviour'";
    assert_eq!(repo.write(sql, [])?, 1);
    assert_eq!(
        round(&repo, answers)?.1[0].0,
        "hunt",
        "one row stopped the work"
    );
    let sql = "SELECT json_quote(state) FROM line WHERE kind = 'behaviour' AND misses = 1";
    assert_eq!(repo.read::<Progress>(sql, [])?, [Progress::Waiting]);
    Ok(())
}

fn mended() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    let wrong: Answers = |step, tries, request| match (step, tries) {
        ("read", 0) => json!({"behaviours":[{"words":"It is fast.","quote":"it is fast"}]}),
        ("derive", 0) => json!({"invariants":[{"words":"It `clamps`.","harm":"high"}]}),
        ("derive", 1) => json!({"invariants":[{"words":"It holds.","harm":"much"}]}),
        ("find", 0) => json!({"how":HOW,"files":[{"path":"gone.ts","why":"It clamps."}]}),
        ("find", 1) => json!({"how":HOW,"files":[{"path":"package.json","why":"It runs."}]}),
        _ => answers(step, tries, request),
    };
    for reasons in [
        &["quote is not in text"][..],
        &["say it in plain words", "unknown variant `much`"],
        &[
            "gone.ts is no production code in catalog",
            "package.json is no production code",
        ],
    ] {
        let (outcome, asked) = round(&repo, wrong)?;
        assert_eq!(
            (outcome, asked.len()),
            (Outcome::Written, 1 + reasons.len())
        );
        for (reason, (_, request)) in reasons.iter().zip(&asked[1..]) {
            let told = request["messages"].as_array().and_then(|all| all.last());
            let told = told.context("no correction")?["content"].to_string();
            assert!(told.contains(reason), "{told}");
        }
    }
    let half: Answers = |_, _, _| {
        json!({"how":format!("{HOW} ").repeat(50),"files":[{"path":"range.ts","why":"It clamps."},
            {"path":"gone.ts","why":"It is gone."}]})
    };
    assert_eq!(round(&repo, answers)?.1[0].0, "hunt");
    let over = "UPDATE line SET state = 'done', outcome = 'no_finding'
        WHERE kind = 'files' AND state = 'waiting' AND added_by <> 'symbiote'";
    assert_eq!(repo.write(over, [])?, 1);
    let again = "UPDATE line SET state = 'waiting', outcome = NULL, tries = 0
        WHERE kind = 'invariant' AND harm = 'low' AND added_by <> 'symbiote'";
    assert_eq!(repo.write(again, [])?, 1);
    let (outcome, asked) = round(&repo, half)?;
    assert_eq!((outcome, asked.len()), (Outcome::Written, 2));
    let files = listed(&repo, Kind::Files)?;
    let Body::Files(place) = &files[2].body else {
        bail!("no files")
    };
    assert_eq!(place.files.len(), 1, "threw away what was right");
    assert_eq!(
        place.how.len(),
        intent::HOW_CHARS_MAX,
        "asked again for less"
    );
    assert!(place.how.starts_with(HOW));
    let told =
        "Refused: entry 2: gone.ts is no production code in catalog that can be repaired here.";
    assert_eq!(repo.inspect(5, false)?["covered"], told);
    Ok(())
}

fn counted() -> Result<()> {
    let dir = tempdir()?;
    let repo = project(dir.path())?;
    let some: Answers = |step, tries, request| match step {
        "derive" if tries == 0 => {
            assert_eq!(request["checks"], json!(["Types", "NeverAbove", "Settles"]));
            let rule = |name| json!({"words":"It holds.","formula":name,"harm":"low"});
            let rules = ["NeverAbove", "NeverAbove", "Settles"].map(rule);
            json!({"invariants":rules, "left_out":left_out(&[&json!("Types"), &json!("Settles")])})
        }
        "derive" => {
            let names = ["Types", "Settles"].into_iter().take(tries);
            let left_out = names.map(|name| json!({"name":name,"why":"types"}));
            json!({"invariants":[
                {"words":"A shown number is never above its limit.","formula":"NeverAbove",
                    "harm":"high"},
                {"words":"It is shown at last.","formula":"shown","harm":"low"}],
                "left_out":left_out.collect::<Vec<_>>()})
        }
        _ => {
            let one = json!({"words":"It holds.","quote":"somebody has set"});
            json!({"behaviours":vec![one; 13]})
        }
    };
    let (outcome, asked) = round(&repo, some)?;
    assert_eq!(
        (outcome, asked.len()),
        (Outcome::Written, 3),
        "a name was lost"
    );
    let told = asked[2].1.to_string();
    for reason in [
        "NeverAbove has 2 entries, give it exactly one",
        "Settles has 2 entries",
        "Settles is neither in invariants nor in left_out",
    ] {
        assert!(told.contains(reason), "not told: {reason}");
    }
    let told = "Refused: entry 2: formula shown is not in request.checks, copy one of them. \
        1 of 3 checked names written down. Left out Types: it only checks types. \
        Left out Settles: it only checks types.";
    assert_eq!(repo.inspect(1, false)?["covered"], told);
    assert_eq!(listed(&repo, Kind::Invariant)?.len(), 1);
    let (outcome, asked) = round(&repo, some)?;
    assert_eq!((outcome, asked[0].0), (Outcome::Interrupted, "read"));
    assert_eq!(round(&repo, answers)?.1[0].0, "find");
    let told = asked[1].1.to_string();
    for reason in [
        "quote has less than 20 characters",
        "13 in behaviours, at most 12 are allowed",
    ] {
        assert!(told.contains(reason), "not told: {reason}");
    }
    Ok(())
}

fn many() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let checked: String = (0..30).map(|at| format!("INVARIANT Rule{at}\n")).collect();
    commit(&repo, "formal/UpperLimit.cfg", Some(&checked))?;
    commit(&repo, SPEC, Some(MODULE))?;
    let all: Answers = |step, _, request| {
        assert_eq!(step, "derive");
        let names = request["checks"].as_array().expect("no names").iter();
        let left_out = names.map(|name| json!({"name":name,"why":"types"}));
        json!({"invariants":[],"left_out":left_out.collect::<Vec<_>>()})
    };
    let (outcome, asked) = round(&repo, all)?;
    assert_eq!((outcome, asked.len()), (Outcome::NoFinding, 1));
    commit(
        &repo,
        "formal/UpperLimit.cfg",
        Some("INVARIANT NeverAbove\n"),
    )?;
    let bare: Answers = |_, tries, _| {
        let name = (tries > 0).then_some("NeverAbove");
        json!({"invariants":[{"words":"A shown number is never above its limit.",
            "formula":name,"harm":"high"}]})
    };
    let (outcome, asked) = round(&repo, bare)?;
    assert_eq!((outcome, asked.len()), (Outcome::Written, 2));
    let told = asked[1].1.to_string();
    assert!(told.contains("entry 1: has no formula"), "{told}");
    assert!(!told.contains("left_out,"), "nothing left out was refused");
    commit(&repo, SPEC, Some(&format!("{MODULE}More words.\n")))?;
    let (outcome, asked) = round(&repo, answers)?;
    assert_eq!((outcome, asked.len()), (Outcome::NoFinding, 0));
    let covered = &repo.inspect(3, false)?["covered"];
    assert_eq!(covered, "Every checked name has its rule already.");
    Ok(())
}

fn namesakes() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let both: Answers = |_, tries, request| {
        assert_eq!(
            request["checks"],
            json!(["Once"]),
            "a namesake was taken for it"
        );
        let source = request["source"].as_str().unwrap_or_default();
        match tries {
            0 => json!({"invariants":[],"left_out":[{"name":"Once","why":"helper"}]}),
            _ => json!({"invariants":[{"words":format!("{source} holds once."),
                "formula":"Once","harm":"high"}]}),
        }
    };
    for (at, name) in (1..).zip(["Asked", "Given"]) {
        let module = format!("---- MODULE {name} ----\nOnce == {name} <= {at}\n====\n");
        commit(
            &repo,
            &format!("formal/{name}.cfg"),
            Some("INVARIANT Once\n"),
        )?;
        commit(&repo, &format!("formal/{name}.tla"), Some(&module))?;
        let (outcome, asked) = round(&repo, both)?;
        assert_eq!((outcome, asked.len()), (Outcome::Written, 2));
        let told = asked[1].1.to_string();
        assert!(told.contains("unknown variant `helper`"), "{told}");
        assert_eq!(listed(&repo, Kind::Invariant)?.len(), at);
        assert!(at < 2 || told.contains("Given.tla"));
    }
    Ok(())
}

fn empty() -> Result<()> {
    const WHY: &str = "It says how to work on the project.";
    const UNTOLD: &str = "Nothing written, no reason given.";
    let nothing: Answers = |_, _, _| json!({"behaviours":[],"invariants":[],"files":[],"how":WHY});
    let because: Answers = |_, _, _| json!({"behaviours":[],"invariants":[],"why":WHY});
    let ends = |before: &[&str], end, told: &str| -> Result<()> {
        let dir = tempdir()?;
        let repo = start(dir.path())?;
        commit(&repo, GUIDE, Some(TEXT))?;
        for step in before {
            assert_eq!(round(&repo, answers)?.1[0].0, *step);
        }
        assert_eq!(round(&repo, end)?.0, Outcome::NoFinding);
        let run = repo.inspect(before.len() as u64 + 1, false)?;
        let rules = listed(&repo, Kind::Invariant)?;
        let rules = rules.iter().map(|rule| format!("row {}: {told}", rule.id));
        let of_each = rules.collect::<Vec<_>>().join(" ");
        let told = [told, &of_each][usize::from(!of_each.is_empty())];
        assert_eq!(run["covered"], told, "after {before:?}");
        Ok(())
    };
    ends(&[], because, WHY)?;
    ends(&[], nothing, UNTOLD)?;
    ends(&["read"], because, WHY)?;
    ends(&["read"], nothing, UNTOLD)?;
    ends(&["read", "derive"], nothing, WHY)
}

fn strict() {
    let quoted = |text: &str, quote: &str| {
        let (words, quote) = ("It holds.".into(), quote.into());
        let starts = vec![];
        let promise = intent::Behaviour {
            words,
            quote,
            starts,
        };
        promise.checked(text).is_ok()
    };
    let text = "The balance is always > 0,\n    whatever   is paid.";
    for (quote, is_there) in [
        ("The balance is always > 0", true),
        ("balance is always > 0, WHATEVER is paid", true),
        ("The **balance** is `always` > 0", true),
        ("The balance is always < 0", false),
        ("The balance is always 0", false),
        ("balance", false),
        ("", false),
    ] {
        assert_eq!(quoted(text, quote), is_there, "{quote:?}");
    }
    assert!(quoted("No loss.\n", "no loss."), "the whole text is short");
    let module = "Kept == Held \\/ word = \"a  b\"\n\nHeld == 1\n";
    let whole = intent::definition(module, "Kept");
    let own = "Kept == Held \\/ word = \"a  b\"";
    for (from, to, earlier, is_same) in [
        ("==", "  ==\n   ", &*whole, true),
        ("a  b", "a b", &*whole, false),
        ("Held == 1", "Held == 2", &*whole, false),
        ("Held == 1", "Other == 1", &*whole, false),
        ("==", "==", own, false),
    ] {
        let now = intent::is_defined(&module.replace(from, to), "Kept", earlier);
        assert_eq!(now, is_same, "{from} to {to}");
    }
}

fn paused() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    assert_eq!(round(&repo, answers)?.1[0].0, "read");
    let paused: Answers = |_, _, _| json!("paused");
    let nothing: Answers = |_, _, _| json!({"finding":null});
    let promise = || Ok::<_, anyhow::Error>(listed(&repo, Kind::Behaviour)?.remove(0));
    for _ in 0..=symbiote_core::line::LOOKS_MAX {
        let (outcome, asked) = round(&repo, paused)?;
        assert_eq!((outcome, asked[0].0), (Outcome::Interrupted, "derive"));
        let row = promise()?;
        assert_eq!((row.tries, row.state), (1, Progress::Taken), "gave it up");
        assert_eq!(round(&repo, nothing)?.1[0].0, "hunt", "did not wait");
        look_again(&repo)?;
        wake(&repo)?;
    }
    let (outcome, asked) = round(&repo, answers)?;
    assert_eq!((outcome, asked[0].0), (Outcome::Written, "derive"));
    assert_eq!((promise()?.tries, promise()?.state), (1, Progress::Done));
    Ok(())
}

fn lost_hunt() -> Result<()> {
    for failures in 1..=3 {
        let dir = tempdir()?;
        let case = sample(Runtime::Bun);
        let repo = init(dir.path(), case)?;
        let first: Answers = |_, turn, _| match turn {
            0 => json!({"command":"echo found"}),
            _ => json!("lost"),
        };
        let mut team = Team {
            sandbox: Disposable::new(case)?,
            model: writer(first),
        };
        for cut in 1..=failures {
            if cut == 2 && failures == 2 {
                team.model.answers = |_, _, _| json!("offline");
            }
            let run = controller(&repo, &mut |_| {})
                .round(&mut team)?
                .context("no hunt")?;
            assert_eq!((run.ticket.id, run.outcome), (1, Outcome::Interrupted));
            let left = repo.unfinished()?;
            if cut == 3 {
                assert!(left.is_empty());
                assert_eq!(repo.inspect(1, false)?["outcome"], "interrupted");
                break;
            }
            assert_eq!(left.len(), 1);
            assert_eq!((left[0].id, left[0].cut_offs), (1, cut));
            assert!(left[0].after_ms > 0);
            wake(&repo)?;
        }
        if failures < 3 {
            team.model.answers = answers;
            let run = controller(&repo, &mut |_| {})
                .round(&mut team)?
                .context("lost hunt")?;
            assert_eq!((run.ticket.id, run.outcome), (1, Outcome::NoFinding));
        }
        let calls = &team.model.asked;
        assert!(
            calls[1].1["messages"][4]["content"]
                .as_str()
                .is_some_and(|s| s.contains("found"))
        );
        assert_eq!(calls[2], calls[1]);
        assert_eq!(calls.last(), calls.get(calls.len() - 2));
    }
    Ok(())
}

fn put_off() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    commit(&repo, GUIDE, Some(TEXT))?;
    assert_eq!(round(&repo, answers)?.1[0].0, "read");
    let wrong: Answers = |_, _, _| json!({"invariants":"none","finding":null});
    let lost: Answers = |_, _, _| json!("lost");
    let promise = || Ok::<_, anyhow::Error>(listed(&repo, Kind::Behaviour)?.remove(0));
    let fails = |answers, tries| -> Result<()> {
        let now = symbiote_engine::now_ms()?;
        let (outcome, asked) = round(&repo, answers)?;
        assert_eq!((outcome, asked[0].0), (Outcome::Interrupted, "derive"));
        let row = promise()?;
        assert_eq!((row.tries, row.state), (tries, Progress::Waiting));
        assert!(due_again(tries, now) <= Some(row.after_ms), "did not wait");
        assert_eq!(round(&repo, wrong)?.1[0].0, "hunt", "did not wait");
        repo.write("UPDATE line SET after_ms = 0", [])?;
        Ok(())
    };
    fails(wrong, 1)?;
    killed(&repo)?;
    repo.write("UPDATE next SET record = '{}'", [])?;
    assert_eq!(round(&repo, wrong)?.0, Outcome::Interrupted);
    assert_eq!(promise()?.tries, 1, "a restart was a try");
    repo.write("UPDATE line SET after_ms = 0", [])?;
    killed(&repo)?;
    fails(lost, 2)?;
    assert_eq!(round(&repo, wrong)?.0, Outcome::Interrupted);
    let row = promise()?;
    assert_eq!((row.tries, row.outcome), (3, Some(Outcome::Interrupted)));
    let run = repo.inspect(row.run.context("no last run")?, false)?;
    assert_eq!(run["stages"][0]["meter"]["reason"], "invalid_row");
    assert_eq!(round(&repo, wrong)?.1[0].0, "hunt", "a fourth try");
    let again = Draft {
        parent: row.parent,
        words: row.words.clone(),
        body: row.body.clone(),
        added_by: AGENT.into(),
        run: None,
    };
    assert_eq!(repo.add_row(&again)?, row.id);
    let row = promise()?;
    assert_eq!((row.tries, row.state), (0, Progress::Waiting));
    let given_up = "UPDATE line SET state = 'done', outcome = 'interrupted' WHERE id = ?1";
    assert_eq!(repo.write(given_up, [row.id])?, 1);
    commit(&repo, GUIDE, Some(&format!("{TEXT}\nMore.\n")))?;
    let (outcome, asked) = round(&repo, answers)?;
    assert_eq!((outcome, asked[0].0), (Outcome::Written, "derive"));
    Ok(())
}

pub(super) fn hold(repo: &Repo, row: u64, step: Action) -> Result<()> {
    let run = "INSERT INTO run (id, record, written)
        SELECT 90 + ?1, json_set(json_remove(record, '$.outcome', '$.finished_ms'),
            '$.run.id', 90 + ?1), -?1 FROM run WHERE id = 1";
    let stage = "INSERT INTO stage (run, nr, record)
        SELECT 90 + ?1, 0, json_set(json_remove(record, '$.duration_ms'), '$.action', ?2 ->> '$')
        FROM stage WHERE run = 1 AND nr = 0";
    let taken = "UPDATE line SET state = 'taken', run = 90 + ?1, takes = takes + 1 WHERE id = ?1";
    assert_eq!(repo.write(run, [row])?, 1);
    assert_eq!(repo.write(stage, (row, json!(step).to_string()))?, 1);
    assert_eq!(repo.write(taken, [row])?, 1);
    Ok(())
}

pub(super) fn cut_off(repo: &Repo, saves: u64) -> Result<()> {
    fuse::light(&repo.store(), &TABLES, Cut::AtSave)?;
    fuse::refuel(&repo.store(), saves)
}

pub(super) fn revive(repo: &Repo) -> Result<Vec<u64>> {
    fuse::refuel(&repo.store(), SAVES_MAX)?;
    repo.recover_workers()
}

pub(super) fn killed(repo: &Repo) -> Result<()> {
    let task = controller(repo, &mut |_| {}).pick(&mut Held::new(), MODELS)?;
    let run = task.context("no work")?.run;
    assert_eq!(repo.recover_workers()?, [run]);
    Ok(())
}

fn cut_at_each_save() -> Result<()> {
    let lives = [
        (0, 0, 0),
        (1, 0, 0),
        (2, 0, 0),
        (3, 0, 0),
        (4, 0, 0),
        (5, 1, 0),
        (6, 1, 1),
        (7, 1, 1),
    ];
    abreast(&lives, |&(saves, asked, written)| {
        let dir = tempdir()?;
        let repo = documents(sources(dir.path())?)?;
        assert!(repo.rows(None, None)?.is_empty());
        repo.write("DELETE FROM next", [])?;
        let mut team = Team {
            sandbox: Disposable::new(sample(Runtime::Bun))?,
            model: Paid::new(writer(answers), &repo, false)?,
        };
        cut_off(&repo, saves)?;
        let work = |team: &mut Team<_, _>| controller(&repo, &mut |_| {}).round(team);
        assert_eq!(work(&mut team).is_err(), saves < 7, "{saves}");
        let below = listed(&repo, Kind::Invariant)?.len();
        let before = (team.model.model.asked.len(), below);
        assert_eq!(before, (asked, written), "at save {saves}");
        fuse::refuel(&repo.store(), SAVES_MAX)?;
        team.model.recover(&repo)?;
        repo.recover_workers()?;
        if saves < 7 {
            let run = work(&mut team)?.context("no work")?;
            assert_eq!(run.outcome, Outcome::Written);
        }
        team.model.enter(&repo)?;
        let tally = team.model.tally(&repo)?;
        let paid = team.model.model.asked.len();
        assert_eq!(paid, 1, "paid twice after save {saves}");
        assert_eq!(tally.lost.len(), asked - written, "told at save {saves}");
        let rows = rows(&repo, None)?;
        let ends: Vec<_> = rows.iter().map(|row| (row.tries, row.outcome)).collect();
        assert_eq!(ends, [(0, None), (0, None), (1, Some(Outcome::Written))]);
        assert_eq!(repo.inspect(1, false)?["outcome"], "written");
        assert!(repo.unfinished()?.is_empty() && repo.working()?.is_empty());
        Ok(())
    })
    .map(drop)
}

fn told_first() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let bug = |words: &str, runtime| Draft {
        parent: None,
        words: words.into(),
        body: Body::Bug(Bug {
            runtime,
            ..Bug::default()
        }),
        added_by: AGENT.into(),
        run: None,
    };
    let landed = repo.add_row(&bug("The total was off by two", None))?;
    let over = "UPDATE line SET state = 'done', outcome = 'landed' WHERE id = ?1";
    assert_eq!(repo.write(over, [landed])?, 1);
    commit(&repo, GUIDE, Some(TEXT))?;
    assert_eq!(round(&repo, answers)?.1[0].0, "read");
    let below = "UPDATE line SET parent = ?1 WHERE kind = 'behaviour'";
    assert_eq!(repo.write(below, [landed])?, 1);
    killed(&repo)?;
    let begun = repo.unfinished()?;
    assert_eq!(begun.len(), 1);
    let approved = "INSERT INTO line (kind, words, body, same, added_by)
        VALUES ('approval', 'as read', '{}', 'a', 'agent')";
    assert_eq!(repo.write(approved, [])?, 1);
    repo.add_row(&Draft {
        parent: None,
        words: "A total never shrinks".into(),
        body: Body::rule(None, Severity::Low, vec![]),
        added_by: AGENT.into(),
        run: None,
    })?;
    let out = "INSERT INTO line (kind, words, body, same, added_by, run)
        VALUES ('proof', 'x', '{\"step\":{\"repair\":{}}}', 'x', 'agent', 1)";
    assert_eq!(repo.write(out, [])?, 1);
    let mut held = Held::from([(1, None)]);
    let mut team = Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: writer(answers),
    };
    let mut emit = |_| {};
    let mut controller = controller(&repo, &mut emit);
    let task = controller.pick(&mut held, team.models())?;
    let done = controller.work(task.context("no work")?, &mut team)?;
    assert!(done.is_break());
    assert_eq!(team.model.asked[0].0, "find", "a rule waited");
    assert_eq!(repo.write("DELETE FROM line WHERE kind = 'proof'", [])?, 1);
    assert_eq!(round(&repo, answers)?.1[0].0, "hunt", "its files waited");
    assert_eq!(repo.unfinished()?, begun);
    commit(&repo, "d.md", Some(TEXT))?;
    repo.add_row(&bug("The total is off by one", Some(Runtime::Zig)))?;
    wake(&repo)?;
    let asked = round(&repo, answers)?.1;
    assert_eq!(
        asked[0].0, "derive",
        "a bug nobody can take let others pass"
    );
    assert!(repo.unfinished()?.is_empty());
    Ok(())
}

fn rested() -> Result<()> {
    let dir = tempdir()?;
    let repo = start(dir.path())?;
    let seats = 4 * symbiote_engine::places()?.div_ceil(8);
    commit(&repo, GUIDE, Some(TEXT))?;
    for nr in 0..seats {
        commit(&repo, &format!("{nr}.md"), Some(TEXT))?;
    }
    let nothing: Answers = |_, _, _| json!({"behaviours":[],"finding":null});
    assert_eq!(round(&repo, nothing)?.1[0].0, "read");
    let readers = repo.offered(0)?.into_iter();
    for row in readers.filter(|row| row.kind == Kind::Project) {
        hold(&repo, row.id, Action::Read)?;
    }
    commit(&repo, "d.md", Some(TEXT))?;
    assert_eq!(
        round(&repo, nothing)?.1[0].0,
        "read",
        "a document waited for an unrelated reader"
    );
    assert_eq!(round(&repo, nothing)?.1[0].0, "hunt");
    Ok(())
}
