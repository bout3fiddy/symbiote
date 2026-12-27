use super::*;
use intent::{Asked, commit, killed, listed, request, round, start};
use symbiote_core::line::Kind;
use symbiote_engine::line::{Body, Progress, Row};

const SPEC: &str = "formal/Rules.tla";
const NAMES: [&str; 5] = ["NeverAbove", "NeverBelow", "OneLimit", "Settles", "Kept"];
const MODULE: &str = "---- MODULE Rules ----\nNeverAbove == shown <= limit\n\
    NeverBelow == shown >= least\nOneLimit == limits = {limit}\n\
    Settles == <>[](shown = limit)\nKept == limit = asked\n====\n";
const CHECKED: &str = "INVARIANTS NeverAbove NeverBelow OneLimit Settles Kept\n";
const WHY: &str = "The least may be raised while the number is on show.";

pub(super) fn replay() -> Result<()> {
    each_on_its_own()?;
    broken_off()?;
    resumed()?;
    half_accepted()
}

fn answers(step: &str, _: usize, told: &Value) -> Value {
    let rules = told["rules"].as_array().map_or(&[][..], Vec::as_slice);
    let rule = &told["invariant"];
    let is_first = rule.as_str().is_some_and(|rule| rule.ends_with("draft 1."));
    let differs = |rule: &Value, source: &Value| {
        let quotes = json!({"rule":rule,"source":source});
        json!({"differs":WHY,"quotes":quotes})
    };
    match (step, told["formula"].as_str().unwrap_or_default()) {
        ("derive", _) => {
            let draft = 1 + u8::from(told["refused"].is_array());
            let names = told["checks"].as_array().map_or(&[][..], Vec::as_slice);
            let rules = names.iter().map(|name| {
                let nr = NAMES.iter().take_while(|known| name != *known).count();
                let words = format!("Rule {nr} of the limit holds, draft {draft}.");
                json!({"words":words,"formula":name,"harm":"high"})
            });
            json!({"invariants":rules.collect::<Vec<_>>()})
        }
        ("find", "NeverBelow") if is_first => differs(rule, &told["definition"]),
        ("find", "OneLimit") if rules.len() > 1 => {
            differs(&rules[0]["invariant"], &rules[0]["definition"])
        }
        ("find", "Settles") if rules.len() > 1 => json!({"places":[]}),
        ("find", _) => json!({"how":"It is clamped once.",
            "files":[{"path":"range.ts","why":"It clamps."}]}),
        _ => json!({"finding":null}),
    }
}

fn lost(step: &str, tries: usize, told: &Value) -> Value {
    match step {
        "find" => json!("lost"),
        _ => answers(step, tries, told),
    }
}

fn project(root: &Path) -> Result<(Repo, Vec<u64>)> {
    let repo = start(root)?;
    commit(&repo, "formal/Rules.cfg", Some(CHECKED))?;
    commit(&repo, SPEC, Some(MODULE))?;
    assert_eq!(round(&repo, answers)?.1[0].0, "derive");
    let rules = listed(&repo, Kind::Invariant)?;
    assert_eq!(rules.len(), NAMES.len());
    Ok((repo, rules.iter().map(|rule| rule.id).collect()))
}

fn searched(asked: &Asked) -> Result<Vec<u64>> {
    assert_eq!(asked[0].0, "find");
    let told = request(&asked[0])?;
    let rules = told["rules"].as_array().context("no rules")?;
    rules
        .iter()
        .map(|rule| rule["row"].as_u64().context("no number"))
        .collect()
}

fn searches(repo: &Repo, count: usize) -> Result<Vec<Vec<u64>>> {
    let mut all = vec![];
    for _ in 0..12 * count {
        let asked = round(repo, answers)?.1;
        if asked[0].0 == "find" {
            all.push(searched(&asked)?);
        }
        if all.len() == count {
            return Ok(all);
        }
    }
    bail!("only {all:?}")
}

fn states(repo: &Repo) -> Result<Vec<(u32, Progress, Option<Outcome>)>> {
    let rules = listed(repo, Kind::Invariant)?.into_iter();
    Ok(rules
        .map(|rule| (rule.tries, rule.state, rule.outcome))
        .collect())
}

fn each_on_its_own() -> Result<()> {
    use Outcome::{Stale, Written};
    use Progress::{Done, Waiting};
    let dir = tempdir()?;
    let (repo, rules) = project(dir.path())?;
    let (outcome, asked) = round(&repo, answers)?;
    assert_eq!((outcome, asked.len()), (Written, 2));
    assert_eq!(searched(&asked)?, rules[..4], "not four in one search");
    let told = asked[1].1["messages"].as_array().and_then(|all| all.last());
    let told = told.context("no correction")?["content"].to_string();
    for (at, is_wrong) in [false, false, true, true].into_iter().enumerate() {
        let is_told = told.contains(&format!("row {}: ", rules[at]));
        assert_eq!(is_told, is_wrong, "{}: {told}", NAMES[at]);
    }
    let ends = [
        (1, Done, Some(Written)),
        (1, Done, Some(Stale)),
        (1, Waiting, None),
        (1, Waiting, None),
        (0, Waiting, None),
    ];
    assert_eq!(states(&repo)?, ends);
    let known = listed(&repo, Kind::Invariant)?;
    let wrong = known.iter().map(|rule| match &rule.body {
        Body::Invariant(rule) => rule.wrong.is_some(),
        _ => false,
    });
    assert_eq!(
        wrong.collect::<Vec<_>>(),
        [false, true, false, false, false]
    );
    let files: Vec<Row> = listed(&repo, Kind::Files)?;
    let below: Vec<_> = files.iter().map(|row| (row.parent, &*row.words)).collect();
    assert_eq!(below, [(Some(rules[0]), &*known[0].words)]);
    let searches = searches(&repo, 4)?;
    let known = listed(&repo, Kind::Invariant)?;
    let new = known.last().context("no rule")?;
    assert_ne!(new.added_by, known[0].added_by, "one author wrote it all");
    let alone = [rules[4], new.id, rules[2], rules[3]].map(|rule| vec![rule]);
    assert_eq!(
        searches, alone,
        "an author's rules, or those asked before, go alone"
    );
    let mut ends = states(&repo)?;
    ends.retain(|end| end.2 != Some(Stale));
    assert!(ends.iter().all(|end| end.2 == Some(Written)), "{ends:?}");
    Ok(())
}

fn broken_off() -> Result<()> {
    let dir = tempdir()?;
    let (repo, rules) = project(dir.path())?;
    let (outcome, asked) = round(&repo, lost)?;
    assert_eq!(outcome, Outcome::Interrupted);
    assert_eq!(searched(&asked)?, rules[..4]);
    let left = [1, 0, 0, 0, 0].map(|tries| (tries, Progress::Waiting, None));
    assert_eq!(states(&repo)?, left, "a lost answer held up the others");
    let known = listed(&repo, Kind::Invariant)?;
    let rests: Vec<_> = known.iter().map(|rule| rule.after_ms > 0).collect();
    assert_eq!(rests, [true, true, true, true, false]);
    repo.write("UPDATE line SET after_ms = 0", [])?;
    let first = searches(&repo, 1)?;
    assert_eq!(first, [&rules[1..]], "asked before, and not alone");
    Ok(())
}

fn resumed() -> Result<()> {
    let dir = tempdir()?;
    let (repo, rules) = project(dir.path())?;
    killed(&repo)?;
    let taken = states(&repo)?.iter().map(|rule| rule.1).collect::<Vec<_>>();
    assert_eq!(taken[3..], [Progress::Taken, Progress::Waiting]);
    let (_, asked) = round(&repo, answers)?;
    assert_eq!(searched(&asked)?, rules[..4], "a restart lost some");
    assert_eq!(repo.last_run()?, 2, "searched twice");
    assert_eq!(states(&repo)?[0].2, Some(Outcome::Written));
    Ok(())
}

fn half_accepted() -> Result<()> {
    let dir = tempdir()?;
    let (repo, rules) = project(dir.path())?;
    let half: intent::Answers = |step, tries, told| match tries {
        0 => answers(step, 0, told),
        _ => json!("paused"),
    };
    let rest: intent::Answers = |step, _, told| match told["formula"].as_str() {
        Some("OneLimit" | "Settles") => intent::answers(step, 0, told),
        _ => json!({"places":[]}),
    };
    let (outcome, asked) = round(&repo, half)?;
    assert_eq!((outcome, asked.len()), (Outcome::Interrupted, 2));
    wake(&repo)?;
    let (outcome, asked) = round(&repo, rest)?;
    assert_eq!(searched(&asked)?, rules[..4], "another search");
    assert_eq!((outcome, asked.len()), (Outcome::Written, 1), "asked again");
    let ends = states(&repo)?.into_iter().map(|end| end.2);
    let written = Some(Outcome::Written);
    let ends: Vec<_> = ends.collect();
    let all = [written, Some(Outcome::Stale), written, written, None];
    assert_eq!(ends, all, "lost what was accepted before the stop");
    Ok(())
}
