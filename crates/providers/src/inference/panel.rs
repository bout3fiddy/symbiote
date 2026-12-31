use super::context::read_source;
use super::exchange::can_resume;
use super::{Exchange, ModelProvider, SUMMARY_CHARS_MAX, clean_summary};
use crate::catalog::MODELS;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use symbiote_core::ballot::{MAJORITY, Reason, VOTERS_MAX, Vote, verdict};
use symbiote_core::intent::says;
use symbiote_core::pile::LISTED_MAX;
use symbiote_core::standing::{Seat, Standings};
use symbiote_core::{Action, Reply, Severity, Step, model_family};
use symbiote_engine::{Basis, Meter, Origin, Plan, Sheet, Shown, Snapshot};

const CHANGES: &str = "review_changes";
const OPEN: &str = "review_open";
const REGRESSION: &str = "review_regression";
const STILL: &str = "review_still";
const LAST: &str = "review_last";
const QUOTE_CHARS_MIN: usize = 12;
const EVIDENCE_BYTES_MAX: usize = 8 * 1024;
const UNQUOTED: &str = "An invariant is only wrong with quotes: rule, words of the invariant, and \
    source, at least 12 characters of its own source (of passage or fixed, if the request has \
    them) that say something else, both copied letter by letter from there. For \
    \"sources_disagree\" source comes from the other document or test, never from program code, \
    and path names it. Something is missing, is not there, or both say the same. Without such \
    words the invariant is right: go on with it as it is.";

const CHANGES_LIST: &str = include_str!("../../prompts/review_list_changes.txt");
const EACH_RETRY: &str = "Return one verdict per bug in \"bugs\". Give each listed \"nr\" once, \
    with approve, reason and summary.";

struct Ballot {
    job: Action,
    voters: Vec<(String, usize)>,
    severity: Option<Severity>,
    votes: Vec<Vote>,
    summaries: Vec<Option<String>>,
    ways: Vec<String>,
    silent: Vec<String>,
    shown: Shown,
    is_final: bool,
}

#[derive(Deserialize)]
struct Quotes {
    rule: String,
    source: String,
    path: Option<String>,
}

#[derive(Deserialize)]
struct Opinion {
    #[serde(default)]
    effort: Value,
    #[serde(skip)]
    severity: Option<Severity>,
    #[serde(flatten)]
    vote: Vote,
    rule_id: Option<String>,
    summary: Option<String>,
    #[serde(default)]
    ways: Value,
    #[serde(default)]
    differences: Value,
    #[serde(skip)]
    call: usize,
    #[serde(skip)]
    shown: Shown,
    #[serde(skip)]
    is_final: bool,
}

pub(super) fn evaluate(
    model: &mut impl ModelProvider,
    step: &Step,
    task: Exchange<'_>,
    stage: &Value,
    sheet: &mut Sheet,
) -> Result<Reply> {
    let job = step.action().expect("a job for the panel");
    assert!(matches!(job, Action::Judge | Action::Review));
    let is_review = job == Action::Review;
    let mut voters = Voters::new(task, job, sheet)?;
    let [who, next] = [[task.who; 2], [CHANGES, LAST]][usize::from(is_review)];
    let mut ballots: Vec<_> = (0..count(stage)).map(|_| Ballot::new(job)).collect();
    let underway = [CHANGES, STILL].map(|seat| voters.begun.iter().any(|(job, _)| job == seat));
    let one = voters.pick(ballots[0].seat(), who).expect("a voter");
    let two = is_review.then(|| voters.pick(Seat::Trial, STILL));
    let two = two.map(|two| two.expect("a second voter"));
    assert!(two.is_none_or(|two| model_family(two) != model_family(one)));
    let is_new = is_review && task.plan.update.is_none();
    let asked = is_new.then(|| [CHANGES, OPEN].map(|role| listed(stage.clone(), role)));
    let whole = is_new.then(|| listed(stage.clone(), LAST));
    let stage = whole.as_ref().unwrap_or(stage);
    let pair = asked.as_ref().map_or([stage; 2], |pair| pair.each_ref());
    let both = is_new && step.asks_twice(None);
    let prompts = (pair, both);
    let is_twice = is_new && (both || sheet.asks_twice);
    let seats = two.map(|two| [(one, CHANGES, is_twice), (two, STILL, both)]);
    if let Some(seats) = seats {
        let first = both.then(|| begins(&task.plan.standings, seats, underway));
        ask(
            model,
            task,
            seats,
            (first.flatten(), prompts),
            (&mut ballots, sheet),
        )?;
    } else {
        let mut local = Sheet::default();
        let said = vote(model, task, one, stage, &mut local);
        record(&mut ballots, (one, said), local, sheet, |_| true)?;
    }
    if is_review {
        vetoes(task, &voters, stage, (&mut ballots, sheet))?;
    }
    let task = Exchange { who: next, ..task };
    settle(
        model,
        (task, &mut voters),
        seats,
        (stage, prompts),
        (&mut ballots, sheet),
    )?;
    conclude(ballots, step, |nr| rule_of(task, nr).is_some(), sheet)
}

type Seated<'a> = (&'a str, &'a str, bool);
type Said = Vec<Option<Opinion>>;
type Known = Vec<(Meter, Vec<Opinion>)>;
type Prompts<'a> = ([&'a Value; 2], bool);

fn runs(stage: &Value) -> impl Iterator<Item = &Value> {
    assert!(stage.is_object());
    let rest = stage["evidence"]["proof"]["rest"].as_array();
    rest.into_iter().flatten().map(|one| &one["run"])
}

fn count(stage: &Value) -> usize {
    let count = 1 + runs(stage).count();
    assert!(count <= LISTED_MAX);
    assert!(runs(stage).all(Value::is_u64));
    count
}

fn named(who: &str, voter: &str, stage: &Value) -> String {
    assert!(!who.is_empty() && !who.contains(['+', ' ']));
    assert!(!voter.is_empty() && !voter.contains(' '));
    let list: String = runs(stage).map(|run| format!("+{run}")).collect();
    assert_eq!(list.is_empty(), count(stage) == 1);
    format!("{who}{list} {voter}")
}

fn begins(
    standings: &Standings,
    [lead, trial]: [Seated<'_>; 2],
    underway: [bool; 2],
) -> Option<usize> {
    assert_ne!(lead.0, trial.0);
    assert!(lead.2 && trial.2);
    match underway {
        [true, true] => None,
        [true, false] => Some(0),
        [false, true] => Some(1),
        [false, false] => standings.review_first([lead.0, trial.0]),
    }
}

fn ask(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    seats: [Seated<'_>; 2],
    (first, prompts): (Option<usize>, Prompts<'_>),
    (ballots, sheet): (&mut [Ballot], &mut Sheet),
) -> Result<()> {
    assert!(ballots.iter().all(|ballot| ballot.votes.is_empty()));
    let mut heard = Vec::with_capacity(seats.len());
    if let Some(first) = first {
        for at in [first, 1 - first] {
            let mut local = Sheet::default();
            let said = closely(model, task, seats[at], prompts, &mut local);
            let is_final = |own: &Option<Opinion>| own.as_ref().is_some_and(|own| own.is_final);
            let is_over = said.as_ref().map_or(true, |said| said.iter().all(is_final));
            heard.push((at, said, local));
            if is_over {
                break;
            }
        }
    } else {
        let (mut left, mut right) = (Sheet::default(), Sheet::default());
        let (one, two) = model.run_parallel(
            |worker| closely(worker, task, seats[0], prompts, &mut left),
            |worker| closely(worker, task, seats[1], prompts, &mut right),
        );
        assert!(two.is_some() || right.meter.calls.is_empty());
        heard.push((0, one, left));
        heard.extend(two.map(|two| (1, two, right)));
    }
    heard.sort_by_key(|(at, ..)| *at);
    assert!(!heard.is_empty() && heard.len() <= seats.len());
    let mut result = Ok(());
    for (at, said, local) in heard {
        let voter = seats[at].0;
        result = result.and(record(ballots, (voter, said), local, sheet, |_| true));
    }
    result
}

fn question_for(who: &str) -> &str {
    match who {
        REGRESSION => CHANGES,
        STILL => OPEN,
        other => other,
    }
}

fn saved(task: Exchange<'_>, voter: &str, stage: &Value) -> Result<Known> {
    assert!(!voter.is_empty());
    let count = count(stage);
    let mut known = vec![];
    for who in [CHANGES, OPEN, REGRESSION, STILL] {
        let question = question_for(who);
        let who = named(who, voter, stage);
        let told = Exchange {
            id: MODELS.iter().find(|own| **own == voter).unwrap_or(&task.id),
            who: &who,
            ..task
        };
        let mut tests = BTreeMap::new();
        let Some((said, mut call)) = told.answered(&mut tests)? else {
            continue;
        };
        if let Ok(Some(mut said)) = Opinion::each(told, said, question, stage, true) {
            for (nr, own) in said.iter_mut().enumerate() {
                own.shown.tests.extend(tests.remove(&nr));
            }
            assert_eq!(said.len(), count);
            ratings(&mut call, stage, &said);
            known.push((call, said));
        }
    }
    Ok(known)
}

fn vetoes(
    task: Exchange<'_>,
    voters: &Voters<'_>,
    stage: &Value,
    (ballots, sheet): (&mut [Ballot], &mut Sheet),
) -> Result<()> {
    assert_eq!(voters.job, Action::Review);
    assert_eq!(ballots.len(), count(stage));
    for (_, voter) in voters.begun.iter().filter(|(job, _)| job != LAST) {
        for (call, said) in saved(task, voter, stage)? {
            let mut is_new = false;
            for (ballot, mut own) in ballots.iter_mut().zip(said) {
                let open = ballot.verdict().is_none_or(|v| v == Reply::Review(true));
                if own.is_final && open && !ballot.has_heard(voter) {
                    let is_fit = |told: &String| (3..=EVIDENCE_BYTES_MAX).contains(&told.len());
                    own.shown.found.extend(Some(own.found()).filter(is_fit));
                    own.call = sheet.meter.calls.len();
                    ballot.count(voter, Some(own), None);
                    is_new = true;
                }
            }
            if is_new {
                sheet.meter.calls.push(call);
            }
        }
    }
    Ok(())
}

fn settle(
    model: &mut impl ModelProvider,
    (task, voters): (Exchange<'_>, &mut Voters<'_>),
    mut seats: Option<[Seated<'_>; 2]>,
    (stage, prompts): (&Value, ([&Value; 2], bool)),
    (ballots, sheet): (&mut [Ballot], &mut Sheet),
) -> Result<()> {
    assert!(!ballots.is_empty());
    assert_eq!(seats.is_some(), ballots[0].job == Action::Review);
    assert!(
        ballots
            .iter()
            .all(|own| own.votes.len() + own.silent.len() > 0)
    );
    let is_open = |ballot: &Ballot| ballot.verdict().is_none();
    let mut vacant = None;
    while ballots.iter().any(is_open) {
        let is_seat = |gone: &str| seats.iter().flatten().any(|seat| seat.2 && seat.0 == gone);
        let silent = ballots.iter().filter(|ballot| is_open(ballot));
        let silent: Vec<_> = silent.filter_map(|ballot| ballot.silent.last()).collect();
        let gone = silent.iter().find(|gone| is_seat(gone));
        let gone = gone.or(silent.first()).map(|gone| gone.to_string());
        let mut left = seats.iter_mut().flatten();
        let empty = left.find(|(voter, _, is_twice)| *is_twice && gone.as_deref() == Some(*voter));
        assert!(empty.is_none() || gone.is_some());
        let is_whole = voters.saved(LAST).is_some();
        let empty = empty.filter(|seat| !is_whole || voters.saved(seat.1).is_some());
        let who = empty.as_ref().map_or(task.who, |seat| seat.1);
        let is_all = empty.is_none();
        let missed = ballots.iter_mut().map(|ballot| {
            let known = ballot.silent.len();
            ballot.silent.retain(|own| Some(own) != gone.as_ref());
            is_open(ballot) && (is_all || ballot.silent.len() < known)
        });
        let missed: Vec<_> = missed.collect();
        let Some(voter) = voters.pick(ballots[0].seat(), who) else {
            break;
        };
        let mut local = Sheet::default();
        let said = if let Some(seat) = empty {
            if !ballots.iter().any(|own| own.has_said(seat.0)) {
                let over = halves(seat.1).map(|who| named(who, seat.0, stage));
                sheet.over.extend(over);
            }
            seat.0 = voter;
            closely(model, task, *seat, prompts, &mut local)
        } else {
            let payload = disputed(ballots, &task.plan.target, stage);
            vote(model, Exchange { who, ..task }, voter, &payload, &mut local)
        };
        if who == LAST
            && let Some(by) = &gone
        {
            let by = vacant.get_or_insert_with(|| by.clone());
            if let Ok(votes) = &said
                && votes.iter().any(Option::is_some)
            {
                let replaced = [CHANGES, STILL].map(|role| named(role, by, stage));
                sheet.over.retain(|name| !replaced.contains(name));
                vacant = None;
            }
        }
        if let Some(call) = local.meter.calls.first_mut() {
            call.instead_of = gone;
        }
        record(ballots, (voter, said), local, sheet, |nr| missed[nr])?;
    }
    Ok(())
}

fn listed(mut stage: Value, question: &str) -> Value {
    assert!(matches!(question, CHANGES | OPEN | LAST));
    let count = count(&stage);
    let told = stage["instructions"].as_str().unwrap_or_default();
    assert!(!told.is_empty());
    let (asked, first) = match question {
        CHANGES => (
            include_str!("../../prompts/review_changes.txt"),
            concat!(
                r#""differences":[{"where":"file:line","who":"route","#,
                r#""before":"result","after":"result","worse":true|false}],"#
            ),
        ),
        OPEN => (
            include_str!("../../prompts/review_open.txt"),
            r#""ways":[{"way":"steps","where":"file:line","closed":true|false}],"#,
        ),
        _ => (include_str!("../../prompts/review_all.txt"), ""),
    };
    let grade = "critical|high|medium|low";
    let grades = if count > 1 && question == CHANGES {
        json!(vec![grade; count])
    } else {
        json!(grade)
    };
    let told = told
        .replace("{question}", asked)
        .replace("{first}", first)
        .replace("{severity}", &grades.to_string());
    if count == 1 {
        stage["instructions"] = json!(told);
        return stage;
    }
    let list = include_str!("../../prompts/review_list.txt");
    let form = match question {
        CHANGES => CHANGES_LIST,
        _ => include_str!("../../prompts/review_list_each.txt"),
    };
    let rules = format!("{list}{form}")
        .replace("{count}", &count.to_string())
        .replace("{last}", &(count - 1).to_string());
    assert!(!rules.contains("{count}") && !rules.contains("{last}"));
    stage["instructions"] = json!(format!("{told}\n\n{rules}"));
    stage
}

fn disputed(ballots: &[Ballot], target: &str, stage: &Value) -> Value {
    assert!(stage["dispute"].is_null());
    assert_eq!(ballots.len(), count(stage));
    let mut payload = stage.clone();
    let mut told = vec![];
    for (nr, ballot) in ballots.iter().enumerate() {
        if ballot.verdict().is_none()
            && let Some(mut own) = ballot.dispute(target)
        {
            if ballots.len() == 1 {
                payload["dispute"] = own;
                break;
            }
            own["nr"] = json!(nr);
            told.push(own);
        }
    }
    if !told.is_empty() {
        payload["dispute"] = Value::Array(told);
    }
    assert!(payload["evidence"] == stage["evidence"]);
    payload
}

fn record(
    ballots: &mut [Ballot],
    (voter, said): (&str, Result<Said>),
    local: Sheet,
    sheet: &mut Sheet,
    is_due: impl Fn(usize) -> bool,
) -> Result<()> {
    let start = sheet.meter.calls.len();
    sheet.meter.calls.extend(local.meter.calls);
    sheet.over.extend(local.over);
    let said = said?;
    assert!(!voter.is_empty());
    assert!(sheet.meter.calls.iter().all(|call| call.calls.is_empty()));
    assert_eq!(said.len(), ballots.len());
    if said.iter().any(Option::is_some) {
        sheet.meter.model.get_or_insert_with(|| voter.into());
    }
    for (nr, (ballot, mut own)) in ballots.iter_mut().zip(said).enumerate() {
        if let Some(own) = &mut own {
            own.call += start;
        }
        let is_final = own.as_ref().is_some_and(|own| own.is_final);
        if is_due(nr) || is_final && ballot.verdict().is_none() {
            let meter = (nr == 0).then_some(&mut sheet.meter);
            ballot.count(voter, own, meter);
        }
    }
    Ok(())
}

fn mark_votes(ballots: &[Ballot], step: &Step, meter: &mut Meter) {
    assert_eq!(ballots.len(), step.rest().len() + 1);
    assert!(ballots.len() <= LISTED_MAX);
    let calls = ballots.iter().flat_map(|ballot| &ballot.voters);
    for (voter, index) in calls.collect::<BTreeSet<_>>() {
        let call = &mut meter.calls[*index];
        assert_eq!(call.model.as_ref(), Some(voter));
        let vote = |ballot: &Ballot| {
            let at = ballot.voters.iter().position(|(_, at)| at == index)?;
            Some(ballot.votes[at].approve)
        };
        let rest = step.rest().iter().zip(&ballots[1..]);
        call.member_votes = rest.map(|(one, ballot)| (one.run, vote(ballot))).collect();
        call.mark_vote(vote(&ballots[0]));
    }
}

fn conclude(
    mut ballots: Vec<Ballot>,
    step: &Step,
    has_rule: impl Fn(usize) -> bool,
    sheet: &mut Sheet,
) -> Result<Reply> {
    mark_votes(&ballots, step, &mut sheet.meter);
    let count = ballots.len();
    assert!((1..=LISTED_MAX).contains(&count));
    assert!(sheet.reasons.is_empty());
    let mut refused = vec![];
    let known = |nr, reply| match reply {
        Reply::WrongInvariant | Reply::SourcesDisagree if !has_rule(nr) => match nr {
            0 => Reply::Judge(false),
            _ => Reply::Review(false),
        },
        reply => reply,
    };
    for (nr, ballot) in ballots.iter_mut().enumerate() {
        let verdict = ballot.verdict().context("unresolved panel")?;
        let shown = std::mem::take(&mut ballot.shown);
        if shown != Shown::default() {
            sheet.shown.insert(nr, shown);
        }
        if count > 1 {
            sheet.reasons.push(ballot.reason(&verdict));
            if verdict != Reply::Review(true) {
                refused.push(nr);
                let unreal =
                    Some(known(nr, verdict)).filter(|reply| *reply != Reply::Review(false));
                sheet.unreal.extend(unreal.map(|reply| (nr, reply)));
                sheet
                    .refused
                    .extend(ballot.told().map(|(by, why)| (nr, by, why)));
            }
        }
    }
    assert!(refused.is_sorted_by(|one, next| one < next));
    assert_eq!(refused.is_empty(), sheet.refused.is_empty());
    assert_eq!(sheet.reasons.len(), if count > 1 { count } else { 0 });
    let own = ballots.swap_remove(0).conclude(sheet)?;
    Ok(match refused.len() {
        _ if count == 1 => known(0, own),
        0 => Reply::Review(true),
        all if all == count => Reply::Review(false),
        _ => Reply::Parted {
            refused,
            fits: false,
        },
    })
}

fn closely(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    (voter, who, is_twice): Seated<'_>,
    ([changes, open], both): ([&Value; 2], bool),
    local: &mut Sheet,
) -> Result<Said> {
    assert!(matches!(who, CHANGES | STILL));
    assert!(local.meter.calls.is_empty());
    if !is_twice {
        let prompt = if who == CHANGES { changes } else { open };
        return vote(model, Exchange { who, ..task }, voter, prompt, local);
    }
    let [worse, still] = halves(who);
    let worse = Exchange { who: worse, ..task };
    let still = Exchange { who: still, ..task };
    assert_ne!(worse.who, still.who);
    let (mut first, mut second) = (Sheet::default(), Sheet::default());
    let (left, right) = model.run_parallel(
        |worker| vote(worker, worse, voter, changes, &mut first),
        |worker| vote(worker, still, voter, open, &mut second),
    );
    let nobody = || (0..count(changes)).map(|_| None).collect();
    let right = right.unwrap_or_else(|| Ok(nobody()));
    if both {
        label(&mut first, CHANGES, &left);
        label(&mut second, OPEN, &right);
    }
    let is_led = match (&left, &right) {
        (Ok(left), Ok(right)) => heavier(left, right),
        _ => false,
    };
    let [mut aside, leading] = if is_led {
        [first, second]
    } else {
        [second, first]
    };
    if let Some(call) = aside.meter.calls.last_mut() {
        call.reason.take_if(|reason| reason == "invalid_vote");
    }
    for sheet in [aside, leading] {
        local.meter.calls.extend(sheet.meter.calls);
        local.over.extend(sheet.over);
    }
    let (mut left, mut right) = (left?, right?);
    let leading = if is_led { &mut right } else { &mut left };
    for own in leading.iter_mut().flatten() {
        own.call = local.meter.calls.len() - 1;
    }
    Ok(left.into_iter().zip(right).map(joined).collect())
}

fn halves(who: &str) -> [&'static str; 2] {
    assert!(matches!(who, CHANGES | STILL));
    if who == CHANGES {
        [CHANGES, OPEN]
    } else {
        [REGRESSION, STILL]
    }
}

fn heavier(left: &Said, right: &Said) -> bool {
    assert!(!left.is_empty());
    assert_eq!(left.len(), right.len());
    let weight = |said: &Said| said.iter().flatten().map(Opinion::weight).max();
    match (weight(left), weight(right)) {
        (Some(left), Some(right)) => right > left,
        (None, Some((_, refuses))) => refuses,
        (Some((_, refuses)), None) => !refuses,
        (None, None) => false,
    }
}

fn joined(halves: (Option<Opinion>, Option<Opinion>)) -> Option<Opinion> {
    let (mut said, other) = match halves {
        (Some(left), Some(right)) if right.weight() > left.weight() => (right, left),
        (Some(left), Some(right)) => (left, right),
        (Some(one), None) | (None, Some(one)) => return Some(one).filter(|one| !one.vote.approve),
        (None, None) => return None,
    };
    assert!(said.weight() >= other.weight());
    assert!(!said.vote.approve || other.vote.approve);
    if !other.vote.approve {
        said.shown.add(other.shown);
        let told = [said.summary.take(), other.summary].into_iter().flatten();
        let told = Vec::from_iter(told).join(" | ");
        said.summary = (!told.is_empty()).then_some(told);
    }
    Some(said)
}

fn label(sheet: &mut Sheet, question: &str, answer: &Result<Said>) {
    assert!(matches!(question, CHANGES | OPEN));
    let calls = &mut sheet.meter.calls;
    let count = calls.len();
    for (at, call) in calls.iter_mut().enumerate() {
        assert!(call.calls.is_empty());
        if call.request.is_none() && call.input_tokens.is_none() {
            continue;
        }
        let detail = match answer {
            Ok(said) if at + 1 == count && said.iter().any(Option::is_some) => {
                let told = said.iter().flatten().map(Opinion::answer);
                Some(told.collect::<Vec<_>>().join(", "))
            }
            _ if call.reason.as_deref() == Some("invalid_vote") => call.reason.clone(),
            _ => call.summary.take(),
        };
        call.summary = Some(match detail {
            Some(detail) => format!("{question} {detail}"),
            None => question.to_owned(),
        });
    }
}

impl Opinion {
    fn read(said: Value, question: &str) -> Option<Self> {
        assert!(!question.is_empty());
        let grade = super::grade(&said["severity"]);
        let mut own: Self = serde_json::from_value(said).ok()?;
        own.severity = grade;
        if !own.vote.is_valid() {
            return None;
        }
        own.summary = clean_summary(own.summary);
        let is_shown = match (question, own.vote.reason) {
            (CHANGES, Some(Reason::Regression)) => true,
            (OPEN, Some(Reason::Incomplete | Reason::Overfit)) => own.is_open(),
            _ => false,
        };
        own.is_final = is_shown && own.summary.is_some();
        assert!(!own.is_final || !own.vote.approve);
        Some(own)
    }

    fn each(
        task: Exchange<'_>,
        said: Value,
        question: &str,
        stage: &Value,
        saved: bool,
    ) -> Result<Option<Vec<Self>>, &'static str> {
        let count = count(stage);
        assert!((1..=LISTED_MAX).contains(&count));
        assert!(matches!(question, CHANGES | OPEN | LAST) || count == 1);
        let read = |nr, own| with_quotes(task, nr, own).map(|vote| Self::read(vote, question));
        if count == 1 {
            return Ok(read(0, said)?.map(|own| vec![own]));
        }
        let changes = question == CHANGES;
        let retry = if changes { CHANGES_LIST } else { EACH_RETRY };
        let bugs = match &said["bugs"] {
            Value::Null if saved => &[][..],
            bugs => bugs.as_array().ok_or(retry)?,
        };
        let mut votes = Vec::with_capacity(count);
        if changes {
            let named = |nr: usize| bugs.iter().any(|own| *own == nr);
            let known = (0..count).filter(|nr| named(*nr)).count();
            let all = saved && bugs.is_empty() && said["approve"] == false;
            if !all && said["approve"] != bugs.is_empty() || known != bugs.len() {
                return Err(CHANGES_LIST);
            }
            for nr in 0..count {
                let mut own = if bugs.is_empty() || named(nr) {
                    said.clone()
                } else {
                    json!({"approve":true, "reason":"supported"})
                };
                own["severity"] = said["severity"][nr].clone();
                votes.push(read(nr, own)?.ok_or(CHANGES_LIST)?);
            }
        } else {
            if bugs.len() != count {
                return Err(EACH_RETRY);
            }
            for nr in 0..count {
                let own = bugs.iter().find(|own| own["nr"] == nr).ok_or(EACH_RETRY)?;
                votes.push(read(nr, own.clone())?.ok_or(EACH_RETRY)?);
            }
        }
        assert_eq!(votes.len(), count);
        Ok(Some(votes))
    }

    fn is_open(&self) -> bool {
        assert!(!self.vote.approve);
        let is_told = |said: &Value| said.as_str().is_some_and(|said| !said.trim().is_empty());
        let is_open = |way: &Value| {
            way["closed"] == false && [&way["way"], &way["where"]].into_iter().all(is_told)
        };
        self.ways
            .as_array()
            .is_some_and(|ways| ways.iter().any(is_open))
    }

    fn found(&self) -> String {
        assert!(!self.vote.approve);
        let [ways, differences] = [&self.ways, &self.differences].map(Value::as_array);
        let open = ways
            .into_iter()
            .flatten()
            .filter(|way| way["closed"] == false);
        let worse = differences.into_iter().flatten();
        let worse = worse.filter(|route| route["worse"] == true);
        json!(open.chain(worse).collect::<Vec<_>>()).to_string()
    }

    fn answer(&self) -> String {
        assert!(self.vote.is_valid());
        assert!(!self.is_final || self.summary.is_some());
        let word = ["rejected", "approved"][usize::from(self.vote.approve)];
        let reason = json!(self.vote.reason);
        format!("{word} {}", reason.as_str().unwrap_or("unspecified"))
    }

    fn weight(&self) -> (bool, bool) {
        assert!(!self.is_final || !self.vote.approve);
        (self.is_final, !self.vote.approve)
    }
}

struct Voters<'a> {
    job: Action,
    standings: &'a Standings,
    related: Vec<String>,
    heard: Vec<String>,
    begun: Vec<(String, String)>,
}

impl<'a> Voters<'a> {
    fn new(task: Exchange<'a>, job: Action, sheet: &mut Sheet) -> Result<Self> {
        let related = sheet.exclude_models.clone();
        let standings = &task.plan.standings;
        let heard = if job == Action::Review {
            sheet.writers.clone()
        } else {
            related.clone()
        };
        let pool = MODELS.iter().copied().filter(|id| !is_kin(id, &heard));
        let has_panel = standings.has_panel(job, &Vec::from_iter(pool), &related);
        ensure!(has_panel, "insufficient independent panel");
        let mut begun = begun(task, sheet)?;
        begun.retain(|(_, voter)| !is_kin(voter, &heard));
        Ok(Self {
            job,
            standings,
            heard,
            related,
            begun,
        })
    }

    fn saved(&self, who: &str) -> Option<usize> {
        assert!(!who.is_empty());
        assert!(self.begun.iter().all(|(job, _)| !job.is_empty()));
        let is_left = |voter: &str| !is_kin(voter, &self.heard);
        let mut begun = self.begun.iter();
        begun.position(|(job, voter)| job == who && is_left(voter))
    }

    fn pick(&mut self, seat: Seat, who: &str) -> Option<&'static str> {
        let known = self.saved(who).map(|at| self.begun.remove(at).1);
        let known = known.and_then(|voter| MODELS.iter().find(|model| **model == voter).copied());
        let next = || {
            let pick = |out: &[String]| self.standings.pick(self.job, seat, MODELS, out);
            let kept = self.begun.iter().filter(|(job, _)| job != LAST);
            let kept = kept.flat_map(|(_, voter)| self.ruled_out(voter));
            let out: Vec<_> = self.heard.iter().cloned().chain(kept).collect();
            pick(&out).or_else(|| pick(&self.heard))
        };
        let voter = known.or_else(next)?;
        assert!(!who.is_empty());
        assert!(!self.heard.iter().any(|known| known == voter));
        self.heard.extend(self.ruled_out(voter));
        assert!(is_kin(voter, &self.heard));
        Some(voter)
    }

    fn ruled_out(&self, voter: &str) -> Vec<String> {
        assert!(!voter.is_empty());
        let mut out = vec![voter.to_owned()];
        if self.job == Action::Review && is_kin(voter, &self.related) {
            out.extend(self.related.iter().cloned());
        }
        assert!(is_kin(voter, &out));
        out
    }
}

fn is_kin(voter: &str, others: &[String]) -> bool {
    assert!(!voter.is_empty());
    let family = model_family(voter);
    others.iter().any(|other| model_family(other) == family)
}

fn begun(task: Exchange<'_>, sheet: &mut Sheet) -> Result<Vec<(String, String)>> {
    let known = task.origin.map(Origin::begun).transpose()?;
    let known = known.unwrap_or_default().into_iter();
    assert!(!task.who.is_empty());
    let voters = known.filter_map(|who| {
        let (job, voter) = who.split_once(' ')?;
        let job = job.split('+').next()?;
        let job = match job {
            OPEN => {
                sheet.asks_twice = true;
                CHANGES
            }
            REGRESSION => STILL,
            job => job,
        };
        Some((job.to_owned(), voter.to_owned()))
    });
    let voters: Vec<_> = voters.collect();
    assert!(voters.iter().all(|(_, voter)| !voter.is_empty()));
    Ok(voters)
}

fn rule_of(task: Exchange<'_>, nr: usize) -> Option<&str> {
    let request = &task.plan.rule_of(nr)?.request;
    let is_told = !request["report"].is_null() || !request["person"].is_null();
    let is_told = is_told || nr == 0 && !task.plan.overruled.is_empty();
    let rule = request["invariant"].as_str().filter(|_| !is_told);
    assert!(request.is_object());
    assert!(rule.is_none_or(|rule| !rule.is_empty()));
    rule
}

fn sources(basis: &Basis, snapshot: &Snapshot) -> Vec<String> {
    let request = &basis.request;
    let told = ["passage", "fixed"].map(|key| request[key].as_str());
    let told: Vec<_> = told.into_iter().flatten().map(str::to_owned).collect();
    if !told.is_empty() {
        return told;
    }
    let files = basis
        .sources()
        .filter_map(|path| read_source(snapshot, path).ok());
    assert!(request["report"].is_null());
    files.collect()
}

pub(super) fn quoted(
    (plan, snapshot, basis): (&Plan, &Snapshot, Option<&Basis>),
    (rule, quotes): (&str, &Value),
    (is_other, why): (bool, &str),
) -> Result<String, &'static str> {
    let basis = basis.ok_or(UNQUOTED)?;
    let quotes = Quotes::deserialize(quotes).map_err(|_| UNQUOTED)?;
    let (words, source) = (quotes.rule, quotes.source);
    let path = quotes
        .path
        .filter(|path| is_other && plan.can_disagree(basis, path));
    let other = path
        .iter()
        .filter_map(|path| read_source(snapshot, path).ok());
    let texts = if is_other {
        other.collect()
    } else {
        sources(basis, snapshot)
    };
    let is_there = texts.iter().any(|text| says(text, &source));
    let is_short = source.trim().chars().count() < QUOTE_CHARS_MIN;
    if !is_there || is_short || !says(rule, &words) || says(&words, &source) {
        return Err(UNQUOTED);
    }
    assert!(!words.is_empty());
    assert_eq!(path.is_some(), is_other);
    let from = path.as_deref().unwrap_or("its source");
    Ok(format!(
        "The rule says “{words}”, {from} says “{source}”. {why}"
    ))
}

fn with_quotes(task: Exchange<'_>, nr: usize, mut vote: Value) -> Result<Value, &'static str> {
    let is_other = vote["reason"] == "sources_disagree";
    if let Some(rule) =
        rule_of(task, nr).filter(|_| is_other || vote["reason"] == "wrong_invariant")
    {
        let basis = task.plan.rule_of(nr);
        if basis.is_some_and(|basis| basis.request["starts"].is_array()) {
            vote["reason"] = json!("wrong_invariant");
            return Ok(vote);
        }
        let why = vote["summary"].as_str().unwrap_or_default();
        let from = (task.plan, task.snapshot, basis);
        let why = quoted(from, (rule, &vote["quotes"]), (is_other, why))?;
        assert!(!why.is_empty());
        vote["summary"] = json!(why);
        assert!(vote.is_object());
    }
    Ok(vote)
}

pub(super) fn tests(task: &Exchange<'_>, diff: &str) -> BTreeMap<usize, String> {
    let (question, _) = task.who.split_once(' ').expect("review voter");
    let count = question.split('+').count();
    assert!((1..=LISTED_MAX).contains(&count));
    let probe = &task.snapshot.probe_path;
    let mut tests = BTreeMap::<usize, String>::new();
    for (at, file) in diff.split("\ndiff --git ").enumerate() {
        let file = if at == 0 {
            file.strip_prefix("diff --git ").unwrap_or("")
        } else {
            file
        };
        let Some((path, to)) = file.lines().next().and_then(|line| line.split_once(" b/")) else {
            continue;
        };
        let Some((header, hunk)) = file.split_once("\n@@ ") else {
            continue;
        };
        if path.strip_prefix("a/") != Some(to)
            || !header.contains("\n+++ b/")
            || !hunk.contains("\n+")
            || header.contains(" 120000")
        {
            continue;
        }
        let numbered =
            |nr: &usize| to == format!("{probe}.review.{nr}") || to == format!("{probe}.{nr}");
        let nr = if count == 1 && (to == probe || task.plan.recipe.is_test(to)) {
            0
        } else if let Some(nr) = (0..count).find(numbered) {
            nr
        } else {
            continue;
        };
        assert!(nr < count);
        let test = tests.entry(nr).or_default();
        if !test.is_empty() {
            test.push('\n');
        }
        test.push_str("diff --git ");
        test.push_str(file);
    }
    tests.retain(|_, test| test.len() <= EVIDENCE_BYTES_MAX);
    assert!(tests.len() <= count);
    tests
}

fn vote(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    voter: &str,
    stage: &Value,
    local: &mut Sheet,
) -> Result<Said> {
    assert!(!voter.is_empty());
    assert!(local.meter.calls.is_empty());
    let (who, count) = (named(task.who, voter, stage), count(stage));
    let question = question_for(task.who);
    let task = Exchange {
        id: voter,
        who: &who,
        without: &[],
        stand_in: &|_, _| None,
        ..task
    };
    let outcome = task.checked(model, stage, local, |said, _, _, (saved, _)| {
        Ok(Opinion::each(task, said, question, stage, saved))
    });
    let mut calls = local.meter.calls.iter();
    assert!(calls.all(|call| call.model.as_deref() == Some(voter)));
    let mut opinions = match outcome {
        Err(err) if can_resume(&err) => return Err(err),
        Err(_) | Ok(Err(_)) => return Ok((0..count).map(|_| None).collect()),
        Ok(Ok(said)) => said,
    };
    for (nr, own) in opinions.iter_mut().flatten().enumerate() {
        own.call = local.meter.calls.len() - 1;
        if stage["own_test"].is_string() && !own.vote.approve {
            own.shown = local.shown.remove(&nr).unwrap_or_default();
            let is_fit = |told: &String| (3..=EVIDENCE_BYTES_MAX).contains(&told.len());
            own.shown.found.extend(Some(own.found()).filter(is_fit));
        }
    }
    if let Some(call) = local.meter.calls.last_mut() {
        match &opinions {
            Some(said) => ratings(call, stage, said),
            None => {
                call.reason = Some("invalid_vote".into());
                local.over.push(who);
            }
        }
    }
    assert!(opinions.as_ref().is_none_or(|said| said.len() == count));
    let mut opinions = opinions.into_iter().flatten();
    Ok((0..count).map(|_| opinions.next()).collect())
}

fn ratings(call: &mut Meter, stage: &Value, said: &[Opinion]) {
    assert_eq!(said.len(), count(stage));
    assert!(call.model.is_some());
    call.severity = said[0].severity;
    let peers = runs(stage).zip(&said[1..]);
    call.member_severities = peers
        .filter_map(|(run, own)| Some((run.as_u64()?, own.severity?)))
        .collect();
    assert!(call.member_severities.len() < said.len());
}

fn dispute_swap(target: &str, first: Option<&str>, second: Option<&str>) -> bool {
    let mut hash: u64 = 0xcbf29ce484222325;
    for part in [target, first.unwrap_or(""), second.unwrap_or("")] {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
    }
    hash & 1 == 1
}

fn is_id(id: &str) -> bool {
    let is_fit = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_';
    (3..=49).contains(&id.len()) && id.as_bytes()[0].is_ascii_lowercase() && id.bytes().all(is_fit)
}

impl Ballot {
    fn new(job: Action) -> Self {
        assert!(matches!(job, Action::Judge | Action::Review));
        Self {
            job,
            voters: Vec::with_capacity(VOTERS_MAX),
            severity: None,
            votes: Vec::with_capacity(VOTERS_MAX),
            summaries: Vec::with_capacity(VOTERS_MAX),
            ways: vec![],
            silent: Vec::new(),
            shown: Shown::default(),
            is_final: false,
        }
    }

    fn told(&self) -> impl Iterator<Item = (String, String)> {
        assert_eq!(self.voters.len(), self.votes.len());
        assert!(self.voters.iter().all(|(by, _)| !by.is_empty()));
        let votes = self.votes.iter().zip(&self.summaries);
        let votes = self.voters.iter().zip(votes);
        let refusals = votes.filter(|(_, (vote, _))| !vote.approve);
        refusals.map(|((by, _), (vote, why))| {
            let reason = || json!(vote.reason).as_str().unwrap_or("refused").to_owned();
            (by.clone(), why.clone().unwrap_or_else(reason))
        })
    }

    fn verdict(&self) -> Option<Reply> {
        let is_yes = self.votes.iter().all(|vote| vote.approve);
        assert!(!self.is_final || self.job == Action::Review && !is_yes);
        assert_eq!(self.votes.len(), self.summaries.len());
        if self.is_final {
            return Some(Reply::Review(false));
        }
        verdict(self.job, &self.votes)
    }

    fn has_said(&self, voter: &str) -> bool {
        assert!(!voter.is_empty());
        assert_eq!(self.votes.len(), self.voters.len());
        self.voters.iter().any(|(own, _)| own == voter)
    }

    fn has_heard(&self, voter: &str) -> bool {
        assert!(!voter.is_empty());
        assert!(!self.silent.iter().any(String::is_empty));
        self.has_said(voter) || self.silent.iter().any(|own| own == voter)
    }

    fn seat(&self) -> Seat {
        assert!(matches!(self.job, Action::Judge | Action::Review));
        assert!(self.votes.len() <= VOTERS_MAX + usize::from(self.is_final));
        match self.job {
            Action::Judge if self.votes.is_empty() => Seat::Alone,
            _ => Seat::Known,
        }
    }

    fn count(&mut self, voter: &str, opinion: Option<Opinion>, meter: Option<&mut Meter>) {
        let is_veto = opinion.as_ref().is_some_and(|own| own.is_final);
        assert!(self.votes.len() < VOTERS_MAX + usize::from(is_veto));
        assert!(!self.silent.iter().any(|known| known == voter));
        let Some(own) = opinion else {
            self.silent.push(voter.to_owned());
            return;
        };
        let is_review = self.job == Action::Review;
        if !is_review && own.vote.approve {
            self.severity = own.severity.or(self.severity);
            self.collect_ways(&own.ways);
        }
        if let Some(meter) = meter.filter(|_| own.vote.approve) {
            if is_review {
                let rule = own.rule_id.filter(|id| is_id(id));
                meter.rule_id = meter.rule_id.take().or(rule);
            } else if meter.effort.is_none() {
                let level = serde_json::from_value(own.effort).ok();
                meter.effort = level.filter(|level| symbiote_core::knobs::LEVELS.contains(level));
            }
        }
        self.voters.push((voter.to_owned(), own.call));
        self.votes.push(own.vote);
        self.summaries.push(own.summary);
        self.shown.add(own.shown);
        self.is_final |= own.is_final;
        assert_eq!(self.votes.len(), self.summaries.len());
    }

    fn collect_ways(&mut self, ways: &Value) {
        use symbiote_core::{WAY_BYTES_MAX, WAYS_MAX, clipped};
        assert_eq!(self.job, Action::Judge);
        let items = ways.as_array().into_iter().flatten();
        for item in items.filter_map(Value::as_str) {
            if self.ways.len() == WAYS_MAX {
                break;
            }
            let way = clipped(item.trim(), WAY_BYTES_MAX);
            if !way.is_empty() && !self.ways.iter().any(|known| known == way) {
                self.ways.push(way.to_owned());
            }
        }
        assert!(self.ways.len() <= WAYS_MAX);
        assert!(self.ways.iter().all(|way| way.len() <= WAY_BYTES_MAX));
    }

    fn dispute(&self, target: &str) -> Option<Value> {
        let ([one, two], [first, second]) = (&self.votes[..], &self.summaries[..]) else {
            return None;
        };
        if one.approve == two.approve {
            return None;
        }
        assert!(!self.is_final);
        let position = |index: usize| {
            let vote = self.votes[index];
            json!({
                "approve": vote.approve,
                "reason": vote.reason,
                "summary": self.summaries[index],
            })
        };
        let swap = usize::from(dispute_swap(target, first.as_deref(), second.as_deref()));
        Some(json!({
            "instruction": "Two earlier reviewers disagreed. Verify every file and \
                line independently before deciding.",
            "position_a": position(swap),
            "position_b": position(1 - swap),
        }))
    }

    fn reason(&self, reply: &Reply) -> Option<String> {
        assert_eq!(self.votes.len(), self.summaries.len());
        let approved = matches!(reply, Reply::Judge(true) | Reply::Review(true));
        let mut winners = self.votes.iter().filter(|vote| vote.approve == approved);
        let leading = if self.is_final {
            winners.next()
        } else {
            winners.next_back()
        };
        let reason = leading.and_then(|vote| vote.reason);
        let reason = json!(reason).as_str().map(str::to_owned);
        assert!(reason.as_ref().is_none_or(|why| !why.is_empty()));
        reason
    }

    fn conclude(self, sheet: &mut Sheet) -> Result<Reply> {
        let reply = self.verdict().context("unresolved panel")?;
        assert!(self.votes.len() <= VOTERS_MAX + usize::from(self.is_final));
        assert_eq!(self.votes.len(), self.summaries.len());
        let approved = matches!(reply, Reply::Judge(true) | Reply::Review(true));
        sheet.meter.reason = self.reason(&reply);
        let winners = self.votes.iter().zip(self.summaries);
        let summaries: Vec<String> = winners
            .filter(|(vote, _)| vote.approve == approved)
            .filter_map(|(_, said)| said)
            .collect();
        if !summaries.is_empty() {
            let joined = summaries.join(" | ");
            let joined = joined.chars().take(MAJORITY * SUMMARY_CHARS_MAX).collect();
            sheet.meter.summary = Some(joined);
        }
        assert!(!self.is_final || !approved);
        if self.job == Action::Judge && approved {
            sheet.meter.severity = self.severity;
            sheet.meter.ways = self.ways;
            sheet.judge_summaries = summaries;
        } else if !approved {
            sheet.correction = Some(json!({"review_summary": summaries}));
        }
        Ok(reply)
    }
}
