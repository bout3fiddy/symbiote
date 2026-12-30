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
use symbiote_core::{Action, Reply, Step, model_family};
use symbiote_engine::{Basis, Meter, Origin, Plan, Sheet, Snapshot};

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

const UNCLEAR: &str = "Your verdict on the listed bugs is not clear. Answer again in the form \
    that was asked for: every number exactly once, no number that is not there, and no bug \
    named in an approval, neither in \"bugs\" nor in \"with\". Every entry that refuses its \
    bug has \"with\", [] if no other part leans on it.";

struct Ballot {
    job: Action,
    voters: Vec<String>,
    severity: Option<symbiote_core::Severity>,
    votes: Vec<Vote>,
    summaries: Vec<Option<String>>,
    silent: Vec<String>,
    evidence: Vec<String>,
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
    #[serde(default)]
    severity: Value,
    #[serde(flatten)]
    vote: Vote,
    rule_id: Option<String>,
    summary: Option<String>,
    #[serde(default)]
    ways: Value,
    #[serde(default)]
    differences: Value,
    #[serde(skip)]
    evidence: Vec<String>,
    #[serde(skip)]
    is_final: bool,
    #[serde(skip)]
    leans_on: Vec<usize>,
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
    let mut voters = Voters::new(task, job, sheet.exclude_models.clone())?;
    let [who, next] = [[task.who; 2], [CHANGES, LAST]][usize::from(is_review)];
    let mut ballots: Vec<_> = (0..count(stage)).map(|_| Ballot::new(job)).collect();
    let underway = [CHANGES, STILL].map(|seat| voters.begun.iter().any(|(job, _)| job == seat));
    let one = voters.pick(ballots[0].seat(), who).expect("a voter");
    let two = is_review.then(|| voters.pick(Seat::Trial, STILL));
    let two = two.map(|two| two.expect("a second voter"));
    assert!(two.is_none_or(|two| model_family(two) != model_family(one)));
    let is_new = is_review && task.plan.update.is_none();
    let asked = is_new.then(|| questions(stage));
    let whole = is_new.then(|| listed(stage.clone(), LAST));
    let stage = whole.as_ref().unwrap_or(stage);
    let pair = asked.as_ref().map_or([stage; 2], |pair| pair.each_ref());
    let both = is_new && step.asks_twice(None);
    let prompts = (pair, both);
    let is_twice = is_new && (both || sheet.asks_twice);
    let seats = two.map(|two| [(one, CHANGES, is_twice), (two, STILL, both)]);
    let mut others = Others::new();
    if let Some(seats) = seats {
        let known = [
            leaving(&saved(task, one, stage)?),
            leaving(&saved(task, seats[1].0, stage)?),
        ];
        for (_, voter) in voters.begun.iter().filter(|(job, _)| job != LAST) {
            if seats.iter().all(|seat| seat.0 != voter) && !others.contains_key(voter) {
                others.insert(voter.clone(), saved(task, voter, stage)?);
            }
        }
        let gone = others.values().flat_map(leaving).collect();
        let first = both.then(|| begins(&task.plan.standings, seats, (underway, &known)));
        ask(
            model,
            task,
            seats,
            (first.flatten(), prompts, known, gone),
            (&mut ballots, sheet),
        )?;
    } else {
        let mut local = Sheet::default();
        let said = vote(model, task, one, stage, &mut local);
        record(&mut ballots, (one, said), local, sheet, |_| true)?;
    }
    if is_review {
        vetoes(task, (&voters, others), stage, (&mut ballots, sheet))?;
    }
    let task = Exchange { who: next, ..task };
    settle(
        model,
        (task, &mut voters),
        seats,
        (stage, prompts),
        (&mut ballots, sheet),
    )?;
    let is_ours = rule_of(task).is_some();
    Ok(match conclude(ballots, step, sheet)? {
        Reply::WrongInvariant | Reply::SourcesDisagree if !is_ours => Reply::Judge(false),
        reply => reply,
    })
}

type Seated<'a> = (&'a str, &'a str, bool);
type Said = Vec<Option<Opinion>>;
type Known = Vec<(Meter, Vec<Opinion>)>;
type Others = BTreeMap<String, Known>;
type Prompts<'a> = ([&'a Value; 2], bool);
type Asked<'a> = (Option<usize>, Prompts<'a>, [Vec<usize>; 2], BTreeSet<usize>);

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
    (underway, [one, two]): ([bool; 2], &[Vec<usize>; 2]),
) -> Option<usize> {
    assert_ne!(lead.0, trial.0);
    assert!(lead.2 && trial.2);
    match underway {
        [true, true] if one.is_empty() && two.is_empty() => None,
        [true, true] => Some(usize::from(two.len() > one.len())),
        [true, false] => Some(0),
        [false, true] => Some(1),
        [false, false] => standings
            .stricter(Action::Review, lead.0, trial.0)
            .map(|first| usize::from(first == trial.0)),
    }
}

fn ask(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    seats: [Seated<'_>; 2],
    (first, prompts, mut known, others): Asked<'_>,
    (ballots, sheet): (&mut [Ballot], &mut Sheet),
) -> Result<()> {
    assert!(ballots.iter().all(|ballot| ballot.votes.is_empty()));
    let mut heard = Vec::with_capacity(seats.len());
    let told = |known: &[usize]| {
        let gone = &others | &known.iter().copied().collect();
        prompts
            .0
            .map(|stage| without(stage, &Vec::from_iter(gone.iter().copied())))
    };
    if let Some(first) = first {
        for at in [first, 1 - first] {
            let mut local = Sheet::default();
            let told = told(&known[1 - at]);
            let told = (told.each_ref(), prompts.1);
            let said = closely(model, task, seats[at], told, &mut local);
            if let Ok(said) = &said {
                let is_gone = |own: &Option<Opinion>| own.as_ref().is_some_and(|own| own.is_final);
                known[at] = (0..said.len()).filter(|nr| is_gone(&said[*nr])).collect();
            }
            let is_over = said.is_err() || known[at].len() == ballots.len();
            heard.push((at, said, local));
            if is_over {
                break;
            }
        }
    } else {
        let (mut left, mut right) = (Sheet::default(), Sheet::default());
        let told = [1, 0].map(|other: usize| told(&known[other]));
        let [first, second] = told.each_ref().map(|pair| (pair.each_ref(), prompts.1));
        let (one, two) = model.run_parallel(
            |worker| closely(worker, task, seats[0], first, &mut left),
            |worker| closely(worker, task, seats[1], second, &mut right),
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

fn saved(task: Exchange<'_>, voter: &str, stage: &Value) -> Result<Known> {
    assert!(!voter.is_empty());
    let count = count(stage);
    let mut known = vec![];
    for (who, question) in [
        (CHANGES, CHANGES),
        (OPEN, OPEN),
        (REGRESSION, CHANGES),
        (STILL, OPEN),
    ] {
        let who = named(who, voter, stage);
        let told = Exchange {
            id: MODELS.iter().find(|own| **own == voter).unwrap_or(&task.id),
            who: &who,
            ..task
        };
        let Some((said, call)) = told.answered()? else {
            continue;
        };
        if let Some(said) = Opinion::each(&filled(said, count), question, count) {
            assert_eq!(said.len(), count);
            known.push((call, said));
        }
    }
    Ok(known)
}

fn leaving(known: &Known) -> Vec<usize> {
    let is_gone = |nr: &usize| {
        let mut said = known.iter().filter_map(|(_, said)| said.get(*nr));
        said.any(|own| own.is_final)
    };
    let gone: Vec<_> = (0..LISTED_MAX).filter(is_gone).collect();
    assert!(gone.len() <= LISTED_MAX);
    assert!(gone.is_empty() || !known.is_empty());
    gone
}

fn vetoes(
    task: Exchange<'_>,
    (voters, mut others): (&Voters<'_>, Others),
    stage: &Value,
    (ballots, sheet): (&mut [Ballot], &mut Sheet),
) -> Result<()> {
    assert_eq!(voters.job, Action::Review);
    assert_eq!(ballots.len(), count(stage));
    for (_, voter) in voters.begun.iter().filter(|(job, _)| job != LAST) {
        let known = match others.get_mut(voter) {
            Some(known) => std::mem::take(known),
            None => saved(task, voter, stage)?,
        };
        for (call, said) in known {
            let mut is_new = false;
            for (ballot, mut own) in ballots.iter_mut().zip(said) {
                if own.is_final && !ballot.is_refused() && !ballot.has_heard(voter) {
                    let is_fit = |told: &String| (3..=EVIDENCE_BYTES_MAX).contains(&told.len());
                    own.evidence.extend(Some(own.found()).filter(is_fit));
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
        let is_leaving = |nr: &usize| ballots[*nr].is_refused();
        let leaving: Vec<_> = (0..ballots.len()).filter(is_leaving).collect();
        let said = if let Some(seat) = empty {
            seat.0 = voter;
            let told = prompts.0.map(|stage| without(stage, &leaving));
            let told = (told.each_ref(), prompts.1);
            closely(model, task, *seat, told, &mut local)
        } else {
            let payload = without(&disputed(ballots, &task.plan.target, stage), &leaving);
            vote(model, Exchange { who, ..task }, voter, &payload, &mut local)
        };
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
    if count == 1 {
        return stage;
    }
    let told = stage["instructions"].as_str().unwrap_or_default();
    assert!(!told.is_empty());
    let list = include_str!("../../prompts/review_list.txt");
    let form = match question {
        CHANGES => include_str!("../../prompts/review_list_changes.txt"),
        _ => include_str!("../../prompts/review_list_each.txt"),
    };
    let rules = format!("{list}{form}")
        .replace("{count}", &count.to_string())
        .replace("{last}", &(count - 1).to_string());
    assert!(!rules.contains("{count}") && !rules.contains("{last}"));
    stage["instructions"] = json!(format!("{told}\n\n{rules}"));
    stage
}

fn without(stage: &Value, gone: &[usize]) -> Value {
    assert!(stage["leaving"].is_null());
    assert!(gone.len() <= count(stage));
    let mut stage = stage.clone();
    if (1..count(&stage)).contains(&gone.len()) {
        stage["leaving"] = json!(gone);
    }
    stage
}

fn disputed(ballots: &[Ballot], target: &str, stage: &Value) -> Value {
    assert!(stage["dispute"].is_null());
    assert_eq!(ballots.len(), count(stage));
    let mut payload = stage.clone();
    let open = ballots.iter().enumerate();
    let open = open.filter(|(_, ballot)| ballot.verdict().is_none());
    let mut told: Vec<_> = open
        .filter_map(|(nr, ballot)| Some((nr, ballot.dispute(target)?)))
        .collect();
    if ballots.len() == 1 {
        if let Some((_, own)) = told.pop() {
            payload["dispute"] = own;
        }
    } else if !told.is_empty() {
        let told = told.into_iter().map(|(nr, mut own)| {
            own["nr"] = json!(nr);
            own
        });
        payload["dispute"] = told.collect();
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
    sheet.meter.calls.extend(local.meter.calls);
    sheet.over.extend(local.over);
    let said = said?;
    assert!(!voter.is_empty());
    assert!(sheet.meter.calls.iter().all(|call| call.calls.is_empty()));
    assert_eq!(said.len(), ballots.len());
    if said.iter().any(Option::is_some) {
        sheet.meter.model.get_or_insert_with(|| voter.into());
    }
    let mut leaning = vec![];
    for (nr, (ballot, own)) in ballots.iter_mut().zip(said).enumerate() {
        let is_final = own.as_ref().is_some_and(|own| own.is_final);
        if is_due(nr) || is_final && !ballot.is_refused() {
            let meter = (nr == 0).then_some(&mut sheet.meter);
            ballot.count(voter, own, meter);
        } else if let Some(own) = own {
            leaning.push((nr, own));
        }
    }
    let falls = |ballots: &[Ballot], own: &Opinion| {
        let mut on = own.leans_on.iter();
        on.any(|on| ballots[*on].is_refused())
    };
    while let Some(at) = leaning.iter().position(|(_, own)| falls(ballots, own)) {
        let (nr, mut own) = leaning.swap_remove(at);
        assert!(!own.vote.approve && !own.leans_on.contains(&nr));
        own.is_final = true;
        if !ballots[nr].is_refused() {
            ballots[nr].count(voter, Some(own), None);
        }
    }
    Ok(())
}

fn mark_votes(ballots: &[Ballot], step: &Step, meter: &mut Meter) {
    assert_eq!(ballots.len(), step.rest().len() + 1);
    assert!(ballots.len() <= LISTED_MAX);
    let voters: BTreeSet<_> = ballots.iter().flat_map(|ballot| &ballot.voters).collect();
    for voter in voters {
        let own = |call: &&mut Meter| call.model.as_ref() == Some(voter);
        let Some(call) = meter.calls.iter_mut().rfind(own) else {
            continue;
        };
        let vote = |ballot: &Ballot| {
            let at = ballot.voters.iter().position(|by| by == voter)?;
            Some(ballot.votes[at].approve)
        };
        let rest = step.rest().iter().zip(&ballots[1..]);
        call.member_votes = rest.map(|(one, ballot)| (one.run, vote(ballot))).collect();
        call.mark_vote(vote(&ballots[0]));
    }
}

fn conclude(mut ballots: Vec<Ballot>, step: &Step, sheet: &mut Sheet) -> Result<Reply> {
    mark_votes(&ballots, step, &mut sheet.meter);
    let count = ballots.len();
    assert!((1..=LISTED_MAX).contains(&count));
    let mut refused = vec![];
    for (nr, ballot) in ballots.iter().enumerate() {
        let verdict = ballot.verdict().context("unresolved panel")?;
        if count > 1 && verdict != Reply::Review(true) {
            refused.push(nr);
            sheet
                .refused
                .extend(ballot.told().map(|(by, why)| (nr, by, why)));
        }
    }
    assert!(refused.is_sorted_by(|one, next| one < next));
    assert_eq!(refused.is_empty(), sheet.refused.is_empty());
    let own = ballots.swap_remove(0).conclude(sheet)?;
    Ok(match refused.len() {
        _ if count == 1 => own,
        0 => Reply::Review(true),
        all if all == count => Reply::Review(false),
        _ => Reply::Parted {
            refused,
            fits: false,
        },
    })
}

fn questions(stage: &Value) -> [Value; 2] {
    let whole = include_str!("../../prompts/review.txt");
    let told = stage["instructions"].as_str().unwrap_or_default();
    let changes = include_str!("../../prompts/review_changes.txt");
    let open = include_str!("../../prompts/review_open.txt");
    [changes, open].map(|question| {
        let asked = told.replacen(whole, question, 1);
        assert!(asked.starts_with(question));
        assert!(asked.len() + whole.len() == told.len() + question.len());
        let mut stage = stage.clone();
        stage["instructions"] = json!(asked);
        let question = [CHANGES, OPEN][usize::from(question == open)];
        listed(stage, question)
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
    if !is_twice || task.plan.update.is_some() {
        let prompt = if who == CHANGES { changes } else { open };
        return vote(model, Exchange { who, ..task }, voter, prompt, local);
    }
    let [worse, still] = if who == CHANGES {
        [CHANGES, OPEN]
    } else {
        [REGRESSION, STILL]
    };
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
    let (left, right) = (left?, right?);
    let has_answer = left.iter().chain(&right).any(Option::is_some);
    let said: Said = left.into_iter().zip(right).map(joined).collect();
    if has_answer && said.iter().all(Option::is_none) {
        let halves = [worse.who, still.who].map(|who| named(who, voter, changes));
        local.over.extend(halves);
    }
    Ok(said)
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
        said.evidence.extend(other.evidence);
        said.leans_on.extend(other.leans_on);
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
        let mut own: Self = serde_json::from_value(said).ok()?;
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

    fn each(said: &Value, question: &str, count: usize) -> Option<Vec<Self>> {
        assert!((1..=LISTED_MAX).contains(&count));
        assert!(matches!(question, CHANGES | OPEN | LAST) || count == 1);
        if count == 1 {
            return Self::read(said.clone(), question).map(|own| vec![own]);
        }
        let bugs = said["bugs"].as_array().map_or(&[][..], Vec::as_slice);
        let of = |nr: usize| {
            if question != CHANGES {
                let own = bugs.iter().find(|own| own["nr"] == nr)?;
                return Self::read(own.clone(), question);
            }
            let is_free = !bugs.is_empty() && !bugs.iter().any(|own| *own == nr);
            let free = json!({"approve": true, "reason": "supported"});
            Self::read(if is_free { free } else { said.clone() }, question)
        };
        let is_clear = if question == CHANGES {
            let is_known = |own: &&Value| (0..count).any(|nr| **own == nr);
            let is_list = said["bugs"].is_null() || said["bugs"].is_array();
            let is_once = (0..count).all(|nr| bugs.iter().filter(|own| **own == nr).count() < 2);
            let is_no = bugs.is_empty() || said["approve"] == false;
            is_list && is_once && is_no && bugs.iter().all(|own| is_known(&own))
        } else {
            bugs.len() == count
        };
        let said = is_clear.then(|| (0..count).map(of).collect::<Option<Vec<_>>>());
        let said = said.flatten()?;
        if question == CHANGES {
            return Some(said);
        }
        Self::together(said, bugs, question)
    }

    fn together(said: Vec<Self>, bugs: &[Value], question: &str) -> Option<Vec<Self>> {
        assert!(matches!(question, OPEN | LAST));
        assert_eq!(said.len(), bugs.len());
        let mut said: Vec<_> = said.into_iter().map(Some).collect();
        let is_told = |own: &&Value| own["approve"] == false || !own["with"].is_null();
        for refusal in bugs.iter().filter(is_told) {
            let on = (0..said.len()).find(|nr| refusal["nr"] == *nr)?;
            let with = refusal["with"].as_array()?;
            if !with.is_empty() && refusal["approve"] != false {
                return None;
            }
            for nr in with {
                let nr = (0..said.len()).find(|known| *nr == *known)?;
                if nr != on {
                    let mut reason = Self::read(refusal.clone(), question)?;
                    reason.leans_on.push(on);
                    said[nr] = joined((said[nr].take(), Some(reason)));
                }
            }
        }
        said.into_iter().collect()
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
    fn new(task: Exchange<'a>, job: Action, related: Vec<String>) -> Result<Self> {
        let standings = &task.plan.standings;
        let has_panel = standings.has_panel(job, MODELS, &related);
        ensure!(has_panel, "insufficient independent panel");
        let is_review = job == Action::Review;
        Ok(Self {
            job,
            standings,
            heard: if is_review { vec![] } else { related.clone() },
            related,
            begun: begun(task)?,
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

fn begun(task: Exchange<'_>) -> Result<Vec<(String, String)>> {
    let known = task.origin.map(Origin::begun).transpose()?;
    let known = known.unwrap_or_default().into_iter();
    assert!(!task.who.is_empty());
    let voters = known.filter_map(|who| {
        let (job, voter) = who.split_once(' ')?;
        let job = job.split('+').next()?;
        let job = match job {
            OPEN => CHANGES,
            REGRESSION => STILL,
            job => job,
        };
        Some((job.to_owned(), voter.to_owned()))
    });
    let voters: Vec<_> = voters.collect();
    assert!(voters.iter().all(|(_, voter)| !voter.is_empty()));
    Ok(voters)
}

fn rule_of(task: Exchange<'_>) -> Option<&str> {
    let request = &task.plan.basis.as_ref()?.request;
    let is_told = !request["report"].is_null() || !request["person"].is_null();
    let is_told = is_told || !task.plan.overruled.is_empty();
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
    (plan, snapshot): (&Plan, &Snapshot),
    (rule, quotes): (&str, &Value),
    (is_other, why): (bool, &str),
) -> Result<String, &'static str> {
    let basis = plan.basis.as_ref().ok_or(UNQUOTED)?;
    let Quotes {
        rule: words,
        source,
        path,
    } = Quotes::deserialize(quotes).map_err(|_| UNQUOTED)?;
    let path = path.filter(|path| is_other && plan.can_disagree(path));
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

fn with_quotes(task: Exchange<'_>, mut vote: Value) -> Result<Value, &'static str> {
    let is_other = vote["reason"] == "sources_disagree";
    if let Some(rule) = rule_of(task).filter(|_| is_other || vote["reason"] == "wrong_invariant") {
        let basis = task.plan.basis.as_ref();
        if basis.is_some_and(|basis| basis.request["starts"].is_array()) {
            vote["reason"] = json!("wrong_invariant");
            return Ok(vote);
        }
        let why = vote["summary"].as_str().unwrap_or_default();
        let from = (task.plan, task.snapshot);
        let why = quoted(from, (rule, &vote["quotes"]), (is_other, why))?;
        assert!(!why.is_empty());
        vote["summary"] = json!(why);
        assert!(vote.is_object());
    }
    Ok(vote)
}

fn lead_quotes(task: Exchange<'_>, mut said: Value) -> Result<Value, &'static str> {
    assert!(!task.who.is_empty());
    let bugs = said.get_mut("bugs").and_then(Value::as_array_mut);
    for own in bugs.into_iter().flatten().filter(|own| own["nr"] == 0) {
        *own = with_quotes(task, own.take())?;
        assert!(own.is_object());
    }
    Ok(said)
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
    let question = match task.who {
        REGRESSION => CHANGES,
        STILL => OPEN,
        other => other,
    };
    let task = Exchange {
        id: voter,
        who: &who,
        without: &[],
        stand_in: &|_, _| None,
        ..task
    };
    let is_told = stage["own_test"].is_string();
    let (mut left, mut unclear) = (None, None);
    let is_clear = |said: &Value| count == 1 || Opinion::each(said, question, count).is_some();
    let outcome = task.checked(model, stage, local, |said, _, desk| {
        let each = said["bugs"].as_array().filter(|_| count > 1);
        let mut each = each.into_iter().flatten();
        let is_refused = said["approve"] == false || each.any(|own| own["approve"] == false);
        left = (is_told && is_refused).then(|| desk.look()).flatten();
        let mut said = with_quotes(task, said);
        if count > 1 {
            said = said.and_then(|said| lead_quotes(task, said));
        }
        unclear = said.clone().ok().filter(|said| !is_clear(said));
        Ok(said.and_then(|said| is_clear(&said).then_some(said).ok_or(UNCLEAR)))
    });
    assert!(
        local
            .meter
            .calls
            .iter()
            .all(|call| call.model.as_deref() == Some(voter))
    );
    let said = match outcome {
        Err(err) if can_resume(&err) => return Err(err),
        Err(_) => None,
        Ok(Err(_)) => unclear.map(|said| filled(said, count)),
        Ok(Ok(said)) => Some(said),
    };
    let nobody = || (0..count).map(|_| None).collect();
    let Some(said) = said.filter(is_clear) else {
        return Ok(nobody());
    };
    let mut opinions = Opinion::each(&said, question, count);
    let refusals = opinions.iter_mut().flatten();
    for own in refusals.filter(|own| is_told && !own.vote.approve) {
        assert!(own.evidence.is_empty());
        let found = [own.found(), left.clone().unwrap_or_default()].into_iter();
        let is_fit = |told: &String| (3..=EVIDENCE_BYTES_MAX).contains(&told.len());
        own.evidence = found.filter(is_fit).collect();
    }
    if let Some(call) = local.meter.calls.last_mut()
        && opinions.is_none()
    {
        call.reason = Some("invalid_vote".into());
    }
    assert!(opinions.as_ref().is_none_or(|said| said.len() == count));
    Ok(opinions.map_or_else(nobody, |said| said.into_iter().map(Some).collect()))
}

fn filled(mut said: Value, count: usize) -> Value {
    assert!((1..=LISTED_MAX).contains(&count));
    let bugs = said.get_mut("bugs").and_then(Value::as_array_mut);
    let refusals = bugs.into_iter().flatten();
    for own in refusals.filter(|own| own["approve"] == false && own["with"].is_null()) {
        let others: Vec<_> = (0..count).filter(|nr| own["nr"] != *nr).collect();
        assert!(others.len() <= count);
        own["with"] = json!(others);
    }
    said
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
            silent: Vec::new(),
            evidence: Vec::new(),
            is_final: false,
        }
    }

    fn told(&self) -> impl Iterator<Item = (String, String)> {
        assert_eq!(self.voters.len(), self.votes.len());
        assert!(self.voters.iter().all(|by| !by.is_empty()));
        let votes = self.votes.iter().zip(&self.summaries);
        let votes = self.voters.iter().zip(votes);
        let refusals = votes.filter(|(_, (vote, _))| !vote.approve);
        refusals.map(|(by, (vote, why))| {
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

    fn has_heard(&self, voter: &str) -> bool {
        assert!(!voter.is_empty());
        assert_eq!(self.votes.len(), self.voters.len());
        let mut known = self.voters.iter().chain(&self.silent);
        known.any(|own| own == voter)
    }

    fn is_refused(&self) -> bool {
        assert!(self.votes.len() == self.voters.len());
        assert!(!self.is_final || !self.votes.is_empty());
        let verdict = self.verdict();
        verdict.is_some_and(|reply| !matches!(reply, Reply::Judge(true) | Reply::Review(true)))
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
        let Some(Opinion {
            effort,
            severity,
            vote,
            rule_id,
            summary,
            evidence,
            is_final,
            ..
        }) = opinion
        else {
            self.silent.push(voter.to_owned());
            return;
        };
        let is_review = self.job == Action::Review;
        if !is_review && vote.approve {
            self.severity = serde_json::from_value(severity).ok();
        }
        if let Some(meter) = meter.filter(|_| vote.approve) {
            if is_review {
                meter.rule_id = meter.rule_id.take().or(rule_id.filter(|id| is_id(id)));
            } else if meter.effort.is_none() {
                let level = serde_json::from_value(effort).ok();
                meter.effort = level.filter(|level| symbiote_core::knobs::LEVELS.contains(level));
            }
        }
        self.voters.push(voter.to_owned());
        self.votes.push(vote);
        self.summaries.push(summary);
        self.evidence.extend(evidence);
        self.is_final |= is_final;
        assert_eq!(self.votes.len(), self.summaries.len());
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

    fn conclude(self, sheet: &mut Sheet) -> Result<Reply> {
        let reply = self.verdict().context("unresolved panel")?;
        let Self {
            job,
            votes,
            summaries,
            evidence,
            is_final,
            ..
        } = self;
        assert!(votes.len() <= VOTERS_MAX + usize::from(is_final));
        assert_eq!(votes.len(), summaries.len());
        let approved = matches!(reply, Reply::Judge(true) | Reply::Review(true));
        let winners = votes.iter().zip(summaries);
        let winners: Vec<_> = winners
            .filter(|(vote, _)| vote.approve == approved)
            .collect();
        let leading = if is_final {
            winners.first()
        } else {
            winners.last()
        };
        let reason = leading.and_then(|(vote, _)| vote.reason);
        sheet.meter.reason = json!(reason).as_str().map(str::to_owned);
        let summaries: Vec<String> = winners.into_iter().filter_map(|(_, said)| said).collect();
        if !summaries.is_empty() {
            let joined = summaries.join(" | ");
            let joined = joined.chars().take(MAJORITY * SUMMARY_CHARS_MAX).collect();
            sheet.meter.summary = Some(joined);
        }
        assert!(!is_final || !approved);
        if job == Action::Judge && approved {
            sheet.meter.severity = self.severity;
            sheet.judge_summaries = summaries;
        } else if !approved {
            sheet.correction =
                Some(json!({"review_summary": summaries, "review_evidence": evidence}));
        }
        Ok(reply)
    }
}
