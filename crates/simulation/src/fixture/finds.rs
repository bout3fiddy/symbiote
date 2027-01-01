mod field;
mod special;
mod special_context;
use super::hunt::{Crew, PASSING, files, found, nothing, one, told_otherwise, work};
use super::intent::{commit, cut_off, ends, killed, listed, quarters, revive};
use super::standings::{record, stage};
use super::told::symbiote;
use super::*;
pub(super) use special::replay as special_hunt;
use symbiote_core::line::{Kind, Rank};
use symbiote_core::{Lens, Severity};
use symbiote_engine::line::{Body, Progress};
use symbiote_engine::{PROBE_BYTES_MAX, Task, now_ms};
use symbiote_providers::catalog::ERGO;

const ASKED: &str = "Is the same mistake anywhere else in this project";
const PASSED: &str = "UPDATE line SET state = 'done', outcome = 'written'
    WHERE kind = 'files' AND added_by <> 'symbiote'";

type Hunters = Team<Crew<'static>, Disposable>;

pub(super) fn replay() -> Result<()> {
    parts(&[
        field::areas,
        field::money,
        field::legacy_account,
        field::credits,
        field::empty,
        field::blocked,
        field::duplicate,
        field::guards,
        || field::entrance(true),
        || field::entrance(false),
        || three_finds(false),
        || three_finds(true),
        shared_hunt,
        || finder("keep"),
        || finder("medium"),
        || finder("control"),
        || finder("missing"),
        || finder("long"),
        || finder("refused"),
        properties,
        from_its_copy,
        known_elsewhere,
        other_promises,
        cut_at_each_save,
        out_of_turns,
        out_of_money,
        never_tired,
        || wrong_rule("wrong_invariant", Outcome::Declined, false),
        || wrong_rule("wrong_invariant", Outcome::Declined, true),
        || wrong_rule("sources_disagree", Outcome::Disputed, false),
        || wrong_rule("sources_disagree", Outcome::Disputed, true),
        || gone_stale(1, false),
        || gone_stale(1, true),
        || gone_stale(2, false),
        all_stale,
        asked_by_a_person,
        asked_about_another,
        requested_first,
        reported_beside_paused,
        side_by_side,
        refused_untried,
    ])
}

pub(super) fn team(hunts: &[Value], verdict: &'static str) -> Result<Hunters> {
    Ok(Team {
        sandbox: Disposable::new(sample(Runtime::Bun))?,
        model: Crew::new(hunts, verdict),
    })
}

fn probe(title: &str) -> String {
    let probe = sample(Runtime::Bun).probe;
    format!("{probe}\nexport const way = '{title}'\n")
}

pub(super) fn find(title: &str) -> Value {
    found(title, &probe(title))
}

pub(super) fn pick(repo: &Repo, held: &mut Held, team: &Hunters) -> Result<Task> {
    pick_from(repo, held, team.models())
}

fn pick_from(repo: &Repo, held: &mut Held, models: &[&str]) -> Result<Task> {
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let task = controller.pick(held, models)?;
    task.context("no work")
}

pub(super) fn act(
    repo: &Repo,
    held: &mut Held,
    task: Task,
    team: &mut Hunters,
) -> Result<Option<Outcome>> {
    let run = task.run;
    let mut controller = Controller {
        repo,
        options: options(),
        emit: &mut |_| {},
    };
    let left = match controller.work(task, team)? {
        ControlFlow::Continue(round) => {
            held.insert(run, Some(round));
            return Ok(None);
        }
        ControlFlow::Break(run) => run,
    };
    held.remove(&run);
    Ok(Some(left.outcome))
}

pub(super) fn finish(
    repo: &Repo,
    held: &mut Held,
    first: Task,
    team: &mut Hunters,
) -> Result<Outcome> {
    let (run, mut task) = (first.run, first);
    for _ in 0..STEPS_MAX {
        if let Some(end) = act(repo, held, task, team)? {
            return Ok(end);
        }
        pair::join(repo, held)?;
        task = pick(repo, held, team)?;
        assert_eq!(task.run, run, "another run came first");
    }
    bail!("run {run} never ends")
}

fn hunted(repo: &Repo, team: &mut Hunters) -> Result<Outcome> {
    let mut held = Held::new();
    let task = pick(repo, &mut held, team)?;
    finish(repo, &mut held, task, team)
}

pub(super) fn landed(repo: &Repo, at: usize) -> Result<()> {
    let bug = &listed(repo, Kind::Bug)?[at];
    assert_eq!(
        repo.land_run(bug.run.context("no fix")?)?.outcome,
        Outcome::Landed
    );
    Ok(())
}

fn refused_untried() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunts = [find("first way"), find("second way"), nothing()];
    hunted(&repo, &mut team(&hunts, "")?)?;
    let finds = listed(&repo, Kind::Bug)?;
    assert_eq!((finds.len(), finds[0].run, finds[1].run), (2, None, None));
    for (find, is_last) in finds.iter().zip([false, true]) {
        let is_taken = files(&repo)?.state == Progress::Taken;
        assert!(is_taken, "looked on while a find is open");
        let ended = refuse(&repo, find.id, "It is meant so.", false)?;
        assert_eq!(ended.outcome, Some(Outcome::Declined));
        let is_over = files(&repo)?.state != Progress::Taken;
        assert_eq!(is_over, is_last, "its files wait for ever");
    }
    Ok(())
}

fn three_finds(is_landed_first: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut held = Held::new();
    let hunts = [
        find("first way"),
        find("first way"),
        find("second way"),
        nothing(),
    ];
    let mut hunters = team(&hunts, "")?;
    let hunt = pick(&repo, &mut held, &hunters)?;
    let run = hunt.run;
    assert_eq!(act(&repo, &mut held, hunt, &mut hunters)?, None);
    let hunt = pick(&repo, &mut held, &hunters)?;
    assert_eq!(hunt.run, run, "the hunt lost its conversation");
    let verdict = ["wrong_behavior", "supported"][usize::from(is_landed_first)];
    let mut others = team(&[], verdict)?;
    let proof = pick(&repo, &mut held, &others)?;
    let bug = listed(&repo, Kind::Bug)?.remove(0);
    let place = files(&repo)?;
    let is_theirs = (bug.run, bug.state, bug.parent);
    let own = (Some(proof.run), Progress::Taken, Some(place.id));
    assert_eq!(is_theirs, own, "the first find waited for the others");
    let end = finish(&repo, &mut held, proof, &mut others)?;
    assert_eq!(act(&repo, &mut held, hunt, &mut hunters)?, None);
    if is_landed_first {
        assert_eq!(end, Outcome::Ready);
        landed(&repo, 0)?;
    } else {
        assert_eq!(end, Outcome::Refuted);
    }
    assert_eq!(files(&repo)?.state, Progress::Taken, "the hunt goes on");
    let hunt = pick(&repo, &mut held, &hunters)?;
    assert_eq!(hunt.run, run, "the hunt lost its conversation");
    let end = finish(&repo, &mut held, hunt, &mut hunters)?;
    assert_eq!(end, Outcome::Written);
    let bugs = findings(&repo, is_landed_first)?;
    let words = bugs.iter().map(|bug| &*bug.words).collect::<Vec<_>>();
    assert_eq!(words, ["first way", "second way"], "one twice");
    assert_eq!(files(&repo)?.state, Progress::Taken, "a find is still open");
    let asked = &hunters.model.asked;
    let is_asked = |call: &&hunt::Call| call.messages.contains(ASKED);
    assert_eq!((asked.len(), asked.iter().filter(is_asked).count()), (4, 3));
    for bug in &bugs {
        assert_eq!(
            (bug.parent, &bug.added_by),
            (Some(place.id), &asked[0].model)
        );
    }
    let map = repo.invariants(10)?;
    assert_eq!(map["invariants"][0]["bugs_total"], 2, "{map}");
    if is_landed_first {
        let (end, _) = work(&repo, &[json!({"finding":null})], "")?;
        assert_eq!(end, Outcome::NoFinding);
    } else {
        assert_eq!(work(&repo, &[], "supported")?.0, Outcome::Ready);
        landed(&repo, 1)?;
    }
    assert_eq!(ends(&repo, Kind::Files)?[0], Some(Outcome::Written));
    assert_eq!(files(&repo)?.parent, place.parent, "no look after a fix");
    let ended = quarters(&repo, "hunt")?;
    assert_eq!(ended, [0, 4, 4], "not judged find by find");
    Ok(())
}

fn findings(repo: &Repo, is_landed_first: bool) -> Result<Vec<Row>> {
    let mut bugs = listed(repo, Kind::Bug)?;
    assert_eq!(bugs.len(), 2 + usize::from(is_landed_first));
    if is_landed_first {
        let partner = bugs.remove(1);
        assert!(partner.parent.is_none());
        assert_eq!(partner.outcome, Some(Outcome::Landed));
    }
    Ok(bugs)
}

fn shared_hunt() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let hunts = [find("first"), find("second"), nothing()];
    assert_eq!(hunted(&repo, &mut team(&hunts, "")?)?, Outcome::Written);
    let mut judges = team(&[], "supported")?;
    judges.model.severity = Some(Severity::High);
    let mut held = Held::new();
    for _ in 0..2 {
        for _ in [Action::Prove, Action::Judge] {
            let task = pick(&repo, &mut held, &judges)?;
            assert_eq!(act(&repo, &mut held, task, &mut judges)?, None);
        }
        for round in held.values_mut() {
            *round = None;
        }
    }
    assert_eq!(judges.model.steps(), ["judge", "judge"]);
    let piles = repo.piles()?.piles;
    assert_eq!(piles.len(), 1);
    assert_eq!(piles[0].bugs.len(), 2);
    let task = pick(&repo, &mut Held::new(), &judges)?;
    assert_eq!(repo.piles()?.chunks[&task.run].len(), 2);
    Ok(())
}

fn finder(case: &str) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let place = files(&repo)?.id;
    let trial = case != "control";
    if place.is_multiple_of(2) == trial {
        let move_row = "UPDATE line SET id = id + 1 WHERE id = ?1";
        assert_eq!(repo.write(move_row, [place])?, 1);
    }
    let read = json!({"command":"cat range.ts && echo hunt-'only'"});
    let mut hunters = team(&[read, find("upper bound"), nothing()], "")?;
    let mut held = Held::new();
    let pool = &hunters.models()[usize::from(!trial)..];
    let hunt = pick_from(&repo, &mut held, pool)?;
    let outcome = finish(&repo, &mut held, hunt, &mut hunters)?;
    assert_eq!(outcome, Outcome::Written);
    let row = listed(&repo, Kind::Bug)?.remove(0);
    assert_eq!(row.id.is_multiple_of(2), trial);
    let found = row.bug()?.finder.as_deref().context("missing finder")?;
    if case == "missing" {
        let clear = "DELETE FROM hunt_context WHERE bug = ?1";
        assert_eq!(repo.write(clear, [row.id])?, 1);
    }
    if case == "long" {
        let sql = "UPDATE hunt_context SET record = json_set(record, '$.messages[1].User', ?2)
            WHERE bug = ?1";
        let full = "x".repeat(2 * symbiote_engine::CONTEXT_BYTES_MAX);
        assert_eq!(repo.write(sql, (row.id, full))?, 1);
    }
    let refused = case == "refused";
    let verdict = if refused { "incomplete" } else { "supported" };
    let mut crew = team(&[], verdict)?;
    let harm = match case {
        "refused" => Severity::Critical,
        "medium" => Severity::Medium,
        _ => Severity::High,
    };
    crew.model.severity = Some(harm);
    for nr in (0..harm.rounds()).rev() {
        let mut fix = sample(Runtime::Bun).fix();
        fix["edits"][0]["after"] = json!(format!("Math.min{}", ".bind(null)".repeat(nr.into())));
        crew.model.fixes.push(fix);
    }
    let expected = [Outcome::Ready, Outcome::Rejected][usize::from(refused)];
    assert_eq!(hunted(&repo, &mut crew)?, expected);
    check_finder(&repo, &crew.model.asked, found, case)
}

fn check_finder(repo: &Repo, calls: &[hunt::Call], found: &str, case: &str) -> Result<()> {
    use symbiote_core::model_family;
    let finder = model_family(found);
    let mut own = false;
    for call in calls {
        if call.step == "repair" {
            own = case != "medium" && call.model == found;
        } else if call.step == "judge" || call.step == "review" && own {
            let family = model_family(&call.model);
            assert_ne!(family, finder, "finder judged its own work");
        }
    }
    let kept = matches!(case, "keep" | "refused");
    let bug = listed(repo, Kind::Bug)?.remove(0);
    let run = repo.inspect(bug.run.context("no lead")?, false)?;
    let stages = run["stages"].as_array().context("no stages")?;
    let first = stages
        .iter()
        .find(|s| s["action"] == "repair")
        .context("no draft")?;
    assert_eq!(first["meter"]["from_hunt"] == true, kept);
    let saved = repo.read::<u64>("SELECT bug FROM hunt_context", [])?;
    assert!(saved.is_empty());
    let drafts: Vec<_> = calls.iter().filter(|call| call.step == "repair").collect();
    let first = &drafts[0].messages;
    assert_eq!(first.contains("hunt-only"), kept, "{case}");
    assert!(!first.contains(ASKED), "saw later finds");
    assert!(first.contains("The limit is exceeded.") && first.contains("failure"));
    if kept {
        assert_eq!(drafts[0].model, found);
    } else if case == "control" {
        let mut judges = calls.iter().filter(|c| c.step == "judge");
        let writer = &drafts[0].model;
        assert!(judges.any(|c| c.model == *writer), "a judge may write");
    }
    if case == "refused" {
        assert_eq!(drafts[1].model, found);
        assert!(drafts[1].messages.contains("hunt-only"));
        assert_ne!(drafts[2].model, found);
        assert!(drafts[2].messages.contains("take_over"));
        assert!(drafts[2].messages.contains("earlier_failures"));
        assert!(!drafts[2].messages.contains("hunt-only"));
    } else {
        assert_eq!(drafts.len(), 1);
        landed(repo, 0)?;
    }
    Ok(())
}

fn starts() {
    use Lens::{Break, Property};
    use symbiote_core::Hunt;

    let picks = |count, serious, cost| {
        let picked = |&seed: &u64| {
            let hunts = (1..=count).map(|run| {
                let lens = if run % 2 == 0 { Property } else { Break };
                Hunt {
                    lens,
                    run,
                    nano_usd: if lens == Property { cost } else { 100 },
                    serious: if lens == Property { serious } else { 1 },
                    weight: 1.0,
                }
            });
            Lens::choose(seed, hunts) == Property
        };
        (1..=512).filter(picked).count()
    };
    let cold = picks(0, 0, 0);
    assert!((200..312).contains(&cold));
    assert!(picks(1, 0, 0) > 100, "a newcomer gets no turn");
    assert!(picks(64, 0, 100) < cold);
    assert!(picks(64, 1, 10) > cold);
    assert!(picks(64, 2, 100) > cold);
    assert!(picks(64, 2, 1000) < cold);
}

fn generated(path: &str) -> (Value, Value, &'static str) {
    let test = r#"import { test, expect } from "bun:test"
import { clampToMaximum as clamp } from "./range"
test("limit", () => expect(clamp(2, 1)).toBe(1))
"#;
    let search = r#"import { test, expect } from "bun:test"
import { clampToMaximum as clamp } from "./range"
test("limits", () => {
    let seed = 2
    const actual = (limits: number[]) => limits.reduce(clamp, 2)
    const expected = (limits: number[]) => Math.min(2, ...limits)
    for (let i = 0; i < 128; i++) {
        const limits = Array.from({length: 4}, () => (seed = seed * 3 % 7))
        if (actual(limits) === expected(limits)) continue
        while (limits.length > 1 && actual(limits.slice(1)) !== expected(limits.slice(1))) {
            limits.shift()
        }
        console.log("smallest", limits.join(","))
        expect(actual(limits)).toBe(expected(limits))
    }
})
"#;
    let write =
        |text| json!({"command":format!("cat >{path} <<'END'\n{text}END\nbun test ./{path}")});
    (write(search), write(test), test)
}

fn properties() -> Result<()> {
    starts();
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let next = || {
        repo.first(repo.discover(None)?, &[ERGO])
            .map(|(plan, _)| plan)
    };
    let plan = next()?;
    assert_eq!(plan.lens, Lens::Property);
    assert!(plan.basis.is_some());
    let path = &plan.recipe.probe_path;
    let (search, small, test) = generated(path);
    let found = json!({"finding":{"title":"upper bound","breaks_invariant":true}});
    let mut crew = team(&[search, small, found, nothing()], "")?;
    assert_eq!(hunted(&repo, &mut crew)?, Outcome::Written);
    assert!(crew.model.asked[1].messages.contains("smallest 1"));
    let words = &crew.model.asked[0].messages;
    for part in [
        "Try to break that invariant",
        "fixed seed",
        "60 seconds",
        "Drop actions",
    ] {
        assert!(words.contains(part), "{part}");
    }
    let row = listed(&repo, Kind::Bug)?.remove(0);
    let bug = row.bug()?;
    let hunt = bug.hunt.context("no finder")?;
    assert_eq!(repo.inspect(hunt, false)?["lens"], "property");
    assert_eq!(
        bug.claim.as_ref().context("no claim")?.probe.trim(),
        test.trim()
    );
    let paid = "UPDATE stage SET record = json_set(record,
        '$.meter.calls[0].estimated_nano_usd', 1000000) WHERE run = ?1";
    assert!(repo.write(paid, [hunt])? > 0);
    let mut judges = team(&[], "supported")?;
    judges.model.severity = Some(Severity::High);
    judges.model.partner_rule = false;
    assert_eq!(hunted(&repo, &mut judges)?, Outcome::Ready);
    let id = repo.above(row.id)?[0].run.context("no proof")?;
    let proof = repo.inspect(id, false)?;
    let first = &proof["stages"][0];
    assert_eq!(first["result"], "reproduced");
    assert_eq!(
        first["meter"]["replays"]
            .as_array()
            .context("no replays")?
            .len(),
        symbiote_core::REPLAYS
    );
    for call in &judges.model.asked {
        let own = call.step == "repair" && row.id.is_multiple_of(2);
        assert_eq!(call.messages.contains("let seed"), own, "{}", call.step);
    }
    landed(&repo, 0)?;
    assert_eq!(repo.last_run()?, 5);
    record(&repo, 6, 0, Outcome::Written, Value::Null)?;
    assert_eq!(repo.inspect(6, false)?["lens"], "break");
    assert_eq!(next()?.lens, Lens::Property);
    repo.feedback(id, symbiote_core::Feedback::FalsePositive)?;
    assert_eq!(next()?.lens, Lens::Break);
    priced(&repo, id, row.parent.context("no place")?)
}

fn priced(repo: &Repo, id: u64, place: u64) -> Result<()> {
    let next = || {
        repo.first(repo.discover(None)?, &[ERGO])
            .map(|(plan, _)| plan)
    };
    repo.feedback(id, symbiote_core::Feedback::Useful)?;
    let miss = stage("hunt", "no_finding", &[(ERGO, None, 100)]);
    record(repo, 10, 0, Outcome::NoFinding, json!([miss]))?;
    let link = "UPDATE run SET record = json_set(record, '$.run.row', ?1) WHERE id = 10";
    assert_eq!(repo.write(link, [place])?, 1);
    assert_eq!(next()?.lens, Lens::Property);
    let cost = "UPDATE stage SET record = json_set(record, '$.meter.calls', json('[]'),
        '$.meter.estimated_nano_usd', 1000000000)
        WHERE run = ?1 AND record ->> '$.action' = 'judge'";
    assert_eq!(repo.write(cost, [id])?, 1);
    assert_eq!(
        next()?.lens,
        Lens::Break,
        "ignored the cost of judging a find"
    );
    Ok(())
}

fn from_its_copy() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let deep = "inner/deep.ts";
    commit(&repo, deep, Some("export const deep = 1\n"))?;
    let place = |target| {
        let found = repo.discover(Some(Runtime::Bun))?;
        let plan = repo.plan_for_target(found, Runtime::Bun, target, None, None)?;
        Ok::<_, anyhow::Error>(plan.recipe.probe_path)
    };
    let (near, far) = (place("range.ts")?, place(deep)?);
    let run = |command: String| json!({"command":command});
    let write = |path: &str, text: &str| run(format!("cat >{path} <<'END'\n{text}END\n"));
    let bare = |title: &str, target: &str| {
        let find = json!({"title":title,"target":target,"breaks_invariant":true});
        json!({"finding":find})
    };
    let (first, other) = (bare("first way", "range.ts"), bare("second way", deep));
    let away = probe("second way").replace("./range", "../range");
    let away = away.replace('\n', ";") + "way.split(/\\n/)\n";
    let size = PROBE_BYTES_MAX + 1;
    let hunts = [
        first.clone(),
        run(format!("yes | head -c {size} >{near}")),
        first.clone(),
        write(&near, PASSING),
        first.clone(),
        bare("second way", "range.ts"),
        write(&near, &away),
        other.clone(),
        write(&far, &away),
        other,
        bare("third way", "range.ts"),
        nothing(),
    ];
    let mut hunters = team(&hunts, "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    let asked = &hunters.model.asked;
    assert_eq!(asked.len(), hunts.len());
    let none = [&near, &far].map(|path| format!("no file {path}"));
    let (big, how) = (format!("has {size} bytes"), format!("bun test ./{far}"));
    for (at, count, told) in [
        (1, 1, &none[0]),
        (3, 1, &big),
        (6, 2, &none[0]),
        (8, 1, &none[1]),
        (8, 1, &how),
        (11, 3, &none[0]),
    ] {
        assert_eq!(asked[at].messages.matches(told).count(), count, "{told}");
    }
    let mend = [write(&near, &probe("first way")), bare("first way", deep)];
    for (hunts, own) in [(&mend[..], "range.ts"), (&[], deep)] {
        let (end, crew) = work(&repo, hunts, "wrong_behavior")?;
        assert_eq!(end, Outcome::Refuted, "{own}: {:?}", crew.steps());
    }
    let bugs = listed(&repo, Kind::Bug)?;
    let targets = bugs.iter().map(|bug| match &bug.body {
        Body::Bug(bug) => bug.target.as_deref(),
        _ => None,
    });
    assert_eq!(targets.collect::<Vec<_>>(), [Some("range.ts"), Some(deep)]);
    Ok(())
}

fn told(crew: &Crew<'_>) -> Result<Vec<Value>> {
    let open = crew.asked.iter().map(|call| {
        let messages: Value = serde_json::from_str(&call.messages)?;
        let payload = merge_payload(&json!({"messages":messages}))?;
        Ok(payload["guidance"]["open_findings"].clone())
    });
    open.collect()
}

fn hears_nothing(crew: &Crew<'_>) -> Result<()> {
    let told = told(crew)?;
    assert!(told.len() > 2, "{told:?}");
    assert!(told.iter().all(Value::is_null), "hears of a bug: {told:?}");
    Ok(())
}

fn started_anew(repo: &Repo, team: &mut Hunters) -> Result<Outcome> {
    for _ in 0..STEPS_MAX {
        let mut held = Held::new();
        repo.write("DELETE FROM talk", [])?;
        let task = pick(repo, &mut held, team)?;
        if let Some(end) = act(repo, &mut held, task, team)? {
            return Ok(end);
        }
        pair::join(repo, &held)?;
    }
    bail!("a run never ends")
}

fn known_elsewhere() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let later = now_ms()? + 3_600_000;
    let asleep = "UPDATE line SET after_ms = ?1 WHERE kind = 'bug'
        OR parent IN (SELECT id FROM line WHERE kind = 'bug')";
    let given_up = "UPDATE line SET state = 'done', outcome = 'rejected'
        WHERE kind = 'bug' AND words = 'given up'";
    for title in ["given up", "a known way"] {
        let passes = probe(title).replace("(12, 9)).toBe(9)", "(12, 9)).toBe(12)");
        let passes = passes.replace("(6, 9)).toBe(6)", "(6, 9)).toBe(9)");
        report(&repo, title, Some("range.ts"), Some(passes))?;
        let mut hunters = team(&[find(title)], "incomplete")?;
        assert_eq!(started_anew(&repo, &mut hunters)?, Outcome::Rejected);
        hears_nothing(&hunters.model)?;
        assert!(repo.write(asleep, [later])? > 0);
        assert_eq!(repo.write(given_up, [])?, 1);
    }
    report(&repo, "only words", Some("range.ts"), None)?;
    assert_eq!(work(&repo, &[], "")?.0, Outcome::Written);
    let (end, crew) = work(&repo, &[find("only words")], "wrong_behavior")?;
    assert_eq!(end, Outcome::Refuted);
    hears_nothing(&crew)?;
    assert!(repo.write(asleep, [later])? > 0);
    let mut hunters = team(&[find("first way"), nothing()], "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    assert_eq!(told(&hunters.model)?[0], json!(["a known way"]));
    let (end, crew) = work(&repo, &[], "supported")?;
    assert_eq!(end, Outcome::Ready, "held back by a similar bug");
    hears_nothing(&crew)
}

fn other_promises() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let ended = [None, Some(Outcome::Interrupted)];
    for (tries, (title, end)) in ["another promise", "one more"]
        .iter()
        .zip(ended)
        .enumerate()
    {
        let mut other = find(title);
        other["finding"]["breaks_invariant"] = json!(false);
        other["finding"]["target"] = json!("other.ts");
        let mut hunters = team(&[other, nothing()], "")?;
        assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
        let bugs = listed(&repo, Kind::Bug)?;
        let Body::Bug(bug) = &bugs[tries].body else {
            bail!("no bug")
        };
        let place = (bugs[tries].parent, bug.target.as_deref());
        assert_eq!(place, (None, Some("other.ts")));
        let row = files(&repo)?;
        assert_eq!((row.tries as usize, row.outcome), (tries + 1, end));
        let map = repo.invariants(10)?;
        let shown = &map["invariants"][0]["bugs"][0];
        assert_eq!(
            (&shown["words"], &shown["is_other"]),
            (&json!(title), &json!(true))
        );
        let (end, crew) = work(&repo, &[], "wrong_behavior")?;
        assert_eq!(end, Outcome::Refuted);
        assert!(crew.asked.iter().all(|call| call.request.is_empty()));
    }
    Ok(())
}

fn cut_at_each_save() -> Result<()> {
    let hunts = [find("first way"), find("second way"), nothing()];
    let lives = Vec::from_iter((0..).zip([0, 0, 0, 1, 1, 2, 2, 2]));
    abreast(&lives, |&(saves, saved)| {
        let dir = tempdir()?;
        let repo = one(dir.path())?;
        cut_off(&repo, saves)?;
        let mut hunters = team(&hunts, "")?;
        let first = hunted(&repo, &mut hunters);
        assert!(first.is_err(), "not cut off after {saves}");
        let asked = hunters.model.asked.len();
        revive(&repo)?;
        let bugs = listed(&repo, Kind::Bug)?.len();
        assert_eq!(bugs, saved, "lost a find after {saves}");
        let left = &hunts[asked..];
        let mut hunters = team(left, "")?;
        let end = hunted(&repo, &mut hunters)?;
        assert_eq!(end, Outcome::Written, "cut after {saves}");
        assert_eq!(hunters.model.asked.len(), left.len(), "paid again");
        for bug in listed(&repo, Kind::Bug)? {
            let row = files(&repo)?;
            assert_eq!((row.state, bug.state), (Progress::Taken, Progress::Waiting));
            assert_eq!(work(&repo, &[], "wrong_behavior")?.0, Outcome::Refuted);
        }
        let row = files(&repo)?;
        assert_eq!(
            (row.state, row.tries),
            (Progress::Waiting, 1),
            "after {saves}"
        );
        if let Some(bug) = listed(&repo, Kind::Bug)?.first() {
            let mut next = team(&[nothing()], "")?;
            assert_eq!(hunted(&repo, &mut next)?, Outcome::NoFinding);
            assert_ne!(next.model.asked[0].model, bug.added_by, "after {saves}");
        }
        assert!(repo.unfinished()?.is_empty() && repo.working()?.is_empty());
        Ok(())
    })
    .map(drop)
}

fn out_of_turns() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunts: Vec<_> = (0..119)
        .map(|at| json!({"command":format!(": way {at}")}))
        .collect();
    hunts.insert(30, find("first way"));
    hunts.push(nothing());
    let mut hunters = team(&hunts, "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    let asked = &hunters.model.asked;
    let is_last = |call: &hunt::Call| call.messages.contains("You are out of turns");
    assert_eq!(asked.len(), hunts.len());
    assert_eq!(
        asked.iter().position(is_last),
        Some(120),
        "more turns than a hunt has"
    );
    Ok(())
}

fn out_of_money() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunters = team(&[find("first way"), Value::Null], "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Interrupted);
    let row = files(&repo)?;
    assert_eq!((row.state, row.tries), (Progress::Taken, 1), "hunted again");
    assert_eq!(work(&repo, &[], "supported")?.0, Outcome::Ready);
    landed(&repo, 0)?;
    assert_eq!(repo.write("UPDATE next SET after_ms = 0", [])?, 1);
    let mut hunters = team(&[nothing()], "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    let ends = ends(&repo, Kind::Files)?;
    assert_eq!(ends, [Some(Outcome::Written), None]);
    Ok(())
}

fn never_tired() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    assert_eq!(repo.write(PASSED, [])?, 1);
    let repeats = symbiote_core::line::LOOKS_MAX as usize;
    let mut hunts: Vec<_> = (0..6).map(|i| find(&format!("way {i}"))).collect();
    hunts.extend(vec![find("way 5"); repeats + 1]);
    let mut hunters = team(&hunts, "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    let asked = &hunters.model.asked;
    assert_eq!(asked.len(), 6 + repeats);
    assert!(asked[0].request.is_empty(), "not a rule of every program");
    assert_eq!(listed(&repo, Kind::Bug)?.len(), 6);
    Ok(())
}

fn gone_stale(hunts: usize, is_out: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let place = files(&repo)?.id;
    commit(&repo, "third.ts", Some("export const third = 3\n"))?;
    let mut first = find("first way");
    first["finding"]["target"] = json!("third.ts");
    let is_alone = is_out || hunts == 2;
    let second = [find("second way"), nothing()][usize::from(is_alone)].clone();
    let mut hunters = team(&[first, second, nothing()], "")?;
    let mut held = Held::new();
    let mut hunt = pick(&repo, &mut held, &hunters)?;
    if is_out {
        assert_eq!(act(&repo, &mut held, hunt, &mut hunters)?, None);
        hunt = pick(&repo, &mut held, &hunters)?;
        assert_eq!(lose(&repo, &mut held)?, Outcome::NoFinding);
    }
    let end = finish(&repo, &mut held, hunt, &mut hunters)?;
    assert_eq!(end, Outcome::Written);
    if !is_out {
        let end = [Outcome::Refuted, Outcome::NoFinding][usize::from(is_alone)];
        assert_eq!(lose(&repo, &mut held)?, end);
    }
    assert_eq!(ends(&repo, Kind::Bug)?[0], Some(Outcome::Stale));
    if hunts == 2 {
        let mut again = team(&[find("second way"), nothing()], "")?;
        assert_eq!(hunted(&repo, &mut again)?, Outcome::Written);
        assert_eq!(work(&repo, &[], "wrong_behavior")?.0, Outcome::Refuted);
    }
    let rows = listed(&repo, Kind::Files)?;
    let row = rows.iter().find(|row| row.id == place);
    let row = row.context("no place")?;
    let own = (row.state, row.tries as usize, row.outcome);
    assert_eq!(own, (Progress::Waiting, hunts, None), "never looked again");
    Ok(())
}

fn all_stale() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    report(&repo, "The limit is not kept.", None, None)?;
    assert_eq!(work(&repo, &[], "")?.1.steps(), ["find"]);
    for title in ["first way", "second way"] {
        assert_eq!(reports(&repo, None)?[0]["state"], "waiting");
        commit(&repo, "third.ts", Some("export const third = 3\n"))?;
        let mut stale = find(title);
        stale["finding"]["target"] = json!("third.ts");
        let mut hunters = team(&[stale, nothing()], "")?;
        assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
        assert_eq!(lose(&repo, &mut Held::new())?, Outcome::NoFinding);
    }
    assert_eq!(
        reports(&repo, None)?.pop().context("no report")?["state"],
        "stale"
    );
    Ok(())
}

fn lose(repo: &Repo, held: &mut Held) -> Result<Outcome> {
    commit(repo, "third.ts", None)?;
    let mut others = team(&[nothing()], "wrong_behavior")?;
    let task = pick(repo, held, &others)?;
    finish(repo, held, task, &mut others)
}

fn wrong_rule(verdict: &'static str, end: Outcome, is_early: bool) -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    told_otherwise(&repo)?;
    let mut held = Held::new();
    let hunts = [find("first way"), find("second way"), nothing()];
    let mut hunters = team(&hunts, "")?;
    let mut hunt = pick(&repo, &mut held, &hunters)?;
    let steps = if is_early { 1 } else { hunts.len() };
    for step in 1..=steps {
        let is_last = act(&repo, &mut held, hunt, &mut hunters)?.is_some();
        assert_eq!(is_last, step == hunts.len());
        hunt = pick(&repo, &mut held, &hunters)?;
    }
    let mut others = team(&[], verdict)?;
    let (proof, hunt) = if is_early {
        (pick(&repo, &mut held, &others)?, Some(hunt))
    } else {
        (hunt, None)
    };
    finish(&repo, &mut held, proof, &mut others)?;
    assert_eq!(files(&repo)?.outcome, Some(end), "waited for the others");
    if let Some(hunt) = hunt {
        let end = finish(&repo, &mut held, hunt, &mut hunters)?;
        assert_eq!(end, Outcome::Written);
    }
    let bugs = ends(&repo, Kind::Bug)?;
    assert!(bugs.len() == 2 && bugs[1].is_none(), "lost a find");
    assert_eq!(work(&repo, &[], "wrong_behavior")?.0, Outcome::Refuted);
    assert_eq!(files(&repo)?.outcome, Some(end));
    Ok(())
}

fn asked_by_a_person() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let lead = Sample {
        path: "other.ts",
        ..sample(Runtime::Bun)
    };
    pair::waiting(&repo, sample(Runtime::Bun))?;
    repo.add_row(&resume::found(lead, None)?.draft())?;
    let id = report(&repo, "The limit is not kept.", None, None)?["id"].clone();
    let mut hunters = team(&[find("first way")], "supported")?;
    for (step, state) in [
        (Action::Find, "waiting"),
        (Action::Hunt, "waiting"),
        (Action::Prove, "ready"),
        (Action::Land, "landed"),
    ] {
        let first = &repo.offered(symbiote_engine::now_ms()?)?[0];
        assert_eq!(first.step, step);
        assert_eq!(
            first.rank,
            Rank::Report,
            "{step:?} lost the place of the report"
        );
        if state == "landed" {
            landed(&repo, 3)?;
        } else {
            hunted(&repo, &mut hunters)?;
        }
        let told = reports(&repo, None)?;
        assert_eq!(told.len(), 1, "one bug, two jobs");
        assert_eq!((&told[0]["id"], &told[0]["state"]), (&id, &json!(state)));
    }
    let left = repo.offered(symbiote_engine::now_ms()?)?;
    assert!(
        left.iter().all(|row| row.rank == Rank::Own),
        "a second job for one report"
    );
    let steps = hunters.model.steps();
    assert_eq!(steps.iter().filter(|step| **step == "hunt").count(), 1);
    assert_eq!(ends(&repo, Kind::Bug)?[1], None, "the lead went first");
    assert_eq!(repo.bug_counts()?["reported"], 1);
    Ok(())
}

fn asked_about_another() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut other = find("first way");
    let mut hunters = team(&[other.clone(), nothing()], "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    report(&repo, "The limit is not kept.", None, None)?;
    let first = repo.offered(now_ms()?)?[0];
    assert_eq!(
        (first.step, first.harm),
        (Action::Prove, Some(Severity::High))
    );
    let delay = "UPDATE line SET after_ms = ?1 WHERE id = ?2";
    assert_eq!(repo.write(delay, (now_ms()? + 3_600_000, first.id))?, 1);
    other["finding"]["breaks_invariant"] = json!(false);
    let mut hunters = team(&[other], "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::NoFinding);
    assert_eq!(hunters.model.steps(), ["find", "hunt"]);
    let bugs = listed(&repo, Kind::Bug)?;
    assert_eq!(bugs[0].words, "first way", "took the words of another bug");
    assert_eq!(bugs[1].outcome, None, "a known bug answered for another");
    let place = files(&repo)?;
    assert_eq!((place.state, place.tries), (Progress::Waiting, 1));
    Ok(())
}

fn requested_first() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut crew = team(&[find("first way"), nothing()], "supported")?;
    assert_eq!(hunted(&repo, &mut crew)?, Outcome::Written);
    let mut held = Held::new();
    let proof = pick(&repo, &mut held, &crew)?;
    let run = proof.run;
    assert_eq!(act(&repo, &mut held, proof, &mut crew)?, None);
    let rest = "UPDATE line SET after_ms = ?1 WHERE kind = 'proof'";
    assert_eq!(repo.write(rest, [now_ms()? + 3_600_000])?, 1);
    for words in ["The text is never empty.", "The text is never cut."] {
        symbiote(&repo, &["add", "invariant", words])?;
    }
    killed(&repo)?;
    wake(&repo)?;
    let begun = repo.unfinished()?;
    let [_, begun] = begun[..] else {
        bail!("no paused search")
    };
    let bug = report(&repo, "The limit is not kept.", None, None)?;
    let judge = pick(&repo, &mut held, &crew)?;
    assert_eq!(judge.run, run, "a serious bug waited for a new search");
    let next = pick(&repo, &mut held, &crew)?.run;
    let row = "SELECT record -> '$.run.row' FROM run WHERE id = ?1";
    let source = |run: u64| repo.read::<Value>(row, [run]);
    assert_eq!(source(next)?, [bug["id"].clone()], "the report waited");
    let next = pick(&repo, &mut held, &crew)?;
    assert_eq!(next.run, begun.id, "a search was left lying");
    let asked = repo
        .offered(now_ms()?)?
        .into_iter()
        .find(|row| row.rank == Rank::Asked);
    let asked = asked.context("missing requested search")?;
    let search = pick(&repo, &mut held, &crew)?;
    assert_eq!(source(search.run)?, [json!(asked.id)]);
    Ok(())
}

fn reported_beside_paused() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    killed(&repo)?;
    wake(&repo)?;
    let paused = files(&repo)?;
    assert_eq!(paused.state, Progress::Taken);
    let bug = report(&repo, "The limit is not kept.", None, None)?;
    let mut crew = team(&[nothing()], "")?;
    assert_eq!(hunted(&repo, &mut crew)?, Outcome::Written);
    let place = files(&repo)?;
    assert_eq!(json!(place.parent), bug["id"]);
    let paths = [&paused, &place].map(|row| match &row.body {
        Body::Files(files) => files.files[0].path.clone(),
        _ => String::new(),
    });
    assert_eq!(paths[0], paths[1], "two files say nothing");
    let task = pick(&repo, &mut Held::new(), &crew)?;
    let row = "SELECT record -> '$.run.row' FROM run WHERE id = ?1";
    let row = repo.read::<Value>(row, [task.run])?;
    assert_eq!(row, [json!(place.id)], "a paused search held up a report");
    Ok(())
}

fn side_by_side() -> Result<()> {
    let dir = tempdir()?;
    let repo = one(dir.path())?;
    let mut hunters = team(&[find("first way"), nothing()], "")?;
    assert_eq!(hunted(&repo, &mut hunters)?, Outcome::Written);
    let mut held = Held::new();
    let mut crew = team(&[], "no edit")?;
    let mut next = || -> Result<Option<String>> {
        let asked = crew.model.asked.len();
        pair::join(&repo, &held)?;
        let task = pick(&repo, &mut held, &crew)?;
        assert_eq!(act(&repo, &mut held, task, &mut crew)?, None);
        let draft = crew.model.asked.get(asked);
        let draft = draft.filter(|call| call.step == "repair");
        Ok(draft.map(|call| call.model.clone()))
    };
    assert_eq!([next()?, next()?], [None, None], "drafted before the vote");
    let failed = stage("repair", "no_valid_edit", &[(ERGO, None, 1)]);
    record(&repo, 21, 0, None, json!([failed]))?;
    let writers = [next()?, next()?].map(Option::unwrap_or_default);
    assert_eq!(writers, [ERGO, ERGO], "an unfinished run changed the draw");
    Ok(())
}
