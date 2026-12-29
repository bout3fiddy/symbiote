use super::context::read_source;
use super::exchange::can_resume;
use super::{Exchange, ModelProvider, SUMMARY_CHARS_MAX, clean_summary};
use crate::catalog::MODELS;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use symbiote_core::ballot::{MAJORITY, Reason, VOTERS_MAX, Vote, verdict};
use symbiote_core::intent::says;
use symbiote_core::standing::{Seat, Standings};
use symbiote_core::{Action, Reply, Step, model_family};
use symbiote_engine::{Basis, Origin, Plan, Sheet, Snapshot};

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

struct Ballot {
    job: Action,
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
    let mut ballot = Ballot {
        job,
        severity: None,
        votes: Vec::with_capacity(VOTERS_MAX),
        summaries: Vec::with_capacity(VOTERS_MAX),
        silent: Vec::new(),
        evidence: Vec::new(),
        is_final: false,
    };
    let underway = [CHANGES, STILL].map(|seat| voters.begun.iter().any(|(job, _)| job == seat));
    let one = voters.pick(ballot.seat(), who).expect("a voter");
    let two = is_review.then(|| voters.pick(Seat::Trial, STILL));
    let two = two.map(|two| two.expect("a second voter"));
    assert!(two.is_none_or(|two| model_family(two) != model_family(one)));
    let is_new = is_review && task.plan.update.is_none();
    let asked = is_new.then(|| questions(stage));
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
            (&mut ballot, sheet),
        )?;
    } else {
        let mut local = Sheet::default();
        let said = vote(model, task, one, stage, &mut local);
        ballot.record(one, said, local, sheet)?;
    }
    let task = Exchange { who: next, ..task };
    settle(
        model,
        (task, &mut voters),
        seats,
        (stage, prompts),
        (&mut ballot, sheet),
    )?;
    let is_ours = rule_of(task).is_some();
    Ok(match ballot.conclude(sheet)? {
        Reply::WrongInvariant | Reply::SourcesDisagree if !is_ours => Reply::Judge(false),
        reply => reply,
    })
}

type Seated<'a> = (&'a str, &'a str, bool);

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
        [false, false] => standings
            .stricter(Action::Review, lead.0, trial.0)
            .map(|first| usize::from(first == trial.0)),
    }
}

fn ask(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    seats: [Seated<'_>; 2],
    (first, prompts): (Option<usize>, ([&Value; 2], bool)),
    (ballot, sheet): (&mut Ballot, &mut Sheet),
) -> Result<()> {
    assert!(ballot.votes.is_empty());
    let mut heard = Vec::with_capacity(seats.len());
    if let Some(first) = first {
        for at in [first, 1 - first] {
            let mut local = Sheet::default();
            let said = closely(model, task, seats[at], prompts, &mut local);
            let is_over = match &said {
                Ok(own) => own.as_ref().is_some_and(|own| own.is_final),
                Err(_) => true,
            };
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
        result = result.and(ballot.record(seats[at].0, said, local, sheet));
    }
    result
}

fn settle(
    model: &mut impl ModelProvider,
    (task, voters): (Exchange<'_>, &mut Voters<'_>),
    mut seats: Option<[Seated<'_>; 2]>,
    (stage, prompts): (&Value, ([&Value; 2], bool)),
    (ballot, sheet): (&mut Ballot, &mut Sheet),
) -> Result<()> {
    assert_eq!(seats.is_some(), ballot.job == Action::Review);
    assert!(ballot.votes.len() + ballot.silent.len() <= VOTERS_MAX);
    while ballot.verdict().is_none() {
        let gone = ballot.silent.pop();
        let mut left = seats.iter_mut().flatten();
        let empty = left.find(|(voter, _, is_twice)| *is_twice && gone.as_deref() == Some(*voter));
        assert!(empty.is_none() || gone.is_some());
        let is_whole = voters.saved(LAST).is_some();
        let empty = empty.filter(|seat| !is_whole || voters.saved(seat.1).is_some());
        let who = empty.as_ref().map_or(task.who, |seat| seat.1);
        let Some(voter) = voters.pick(ballot.seat(), who) else {
            break;
        };
        let mut local = Sheet::default();
        let said = if let Some(seat) = empty {
            seat.0 = voter;
            closely(model, task, *seat, prompts, &mut local)
        } else {
            let mut payload = stage.clone();
            ballot.dispute(&task.plan.target, &mut payload);
            vote(model, Exchange { who, ..task }, voter, &payload, &mut local)
        };
        if let Some(call) = local.meter.calls.first_mut() {
            call.instead_of = gone;
        }
        ballot.record(voter, said, local, sheet)?;
    }
    Ok(())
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
        stage
    })
}

fn closely(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    (voter, who, is_twice): Seated<'_>,
    ([changes, open], both): ([&Value; 2], bool),
    local: &mut Sheet,
) -> Result<Option<Opinion>> {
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
    let right = right.unwrap_or(Ok(None));
    if both {
        label(&mut first, CHANGES, &left);
        label(&mut second, OPEN, &right);
    }
    let is_led = match (&left, &right) {
        (Ok(Some(left)), Ok(Some(right))) => right.weight() > left.weight(),
        (Ok(None), Ok(Some(right))) => !right.vote.approve,
        (Ok(Some(left)), Ok(None)) => left.vote.approve,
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
    let (mut said, other) = if is_led { (right, left) } else { (left, right) };
    if said.is_none() && other.is_some() {
        let halves = [worse.who, still.who].map(|who| format!("{who} {voter}"));
        local.over.extend(halves);
    }
    assert!(!is_led || said.as_ref().is_none_or(|said| !said.vote.approve));
    if let (Some(said), Some(other)) = (&mut said, other)
        && !other.vote.approve
    {
        said.evidence.extend(other.evidence);
        let told = [said.summary.take(), other.summary].into_iter().flatten();
        let told = Vec::from_iter(told).join(" | ");
        said.summary = (!told.is_empty()).then_some(told);
    }
    Ok(said)
}

fn label(sheet: &mut Sheet, question: &str, answer: &Result<Option<Opinion>>) {
    assert!(matches!(question, CHANGES | OPEN));
    let calls = &mut sheet.meter.calls;
    let count = calls.len();
    for (at, call) in calls.iter_mut().enumerate() {
        assert!(call.calls.is_empty());
        if call.request.is_none() && call.input_tokens.is_none() {
            continue;
        }
        let detail = match answer {
            Ok(Some(own)) if at + 1 == count => Some(own.answer()),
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
        let why = vote["summary"].as_str().unwrap_or_default();
        let from = (task.plan, task.snapshot);
        let why = quoted(from, (rule, &vote["quotes"]), (is_other, why))?;
        assert!(!why.is_empty());
        vote["summary"] = json!(why);
        assert!(vote.is_object());
    }
    Ok(vote)
}

fn vote(
    model: &mut impl ModelProvider,
    task: Exchange<'_>,
    voter: &str,
    stage: &Value,
    local: &mut Sheet,
) -> Result<Option<Opinion>> {
    assert!(!voter.is_empty());
    assert!(local.meter.calls.is_empty());
    let who = format!("{} {voter}", task.who);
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
    let (is_told, mut left) = (stage["own_test"].is_string(), None);
    let outcome = task.checked(model, stage, local, |vote, _, desk| {
        let is_refused = is_told && vote["approve"] == false;
        left = is_refused.then(|| desk.look()).flatten();
        Ok(with_quotes(task, vote))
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
        Err(_) | Ok(Err(_)) => return Ok(None),
        Ok(Ok(said)) => said,
    };
    let mut opinion = Opinion::read(said, question);
    if let Some(own) = opinion.as_mut().filter(|own| is_told && !own.vote.approve) {
        assert!(own.evidence.is_empty());
        let found = [own.found(), left.unwrap_or_default()].into_iter();
        let is_fit = |told: &String| (3..=EVIDENCE_BYTES_MAX).contains(&told.len());
        own.evidence = found.filter(is_fit).collect();
    }
    if let Some(call) = local.meter.calls.last_mut()
        && opinion.is_none()
    {
        call.reason = Some("invalid_vote".into());
    }
    Ok(opinion)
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

impl Ballot {
    fn verdict(&self) -> Option<Reply> {
        let is_yes = self.votes.iter().all(|vote| vote.approve);
        assert!(!self.is_final || self.job == Action::Review && !is_yes);
        assert_eq!(self.votes.len(), self.summaries.len());
        let refused = self.is_final.then_some(Reply::Review(false));
        verdict(self.job, &self.votes).or(refused)
    }

    fn seat(&self) -> Seat {
        assert!(matches!(self.job, Action::Judge | Action::Review));
        assert!(self.votes.len() <= VOTERS_MAX);
        match self.job {
            Action::Judge if self.votes.is_empty() => Seat::Alone,
            _ => Seat::Known,
        }
    }

    fn record(
        &mut self,
        voter: &str,
        opinion: Result<Option<Opinion>>,
        local: Sheet,
        sheet: &mut Sheet,
    ) -> Result<()> {
        assert!(self.votes.len() < VOTERS_MAX);
        assert!(!self.silent.iter().any(|known| known == voter));
        let start = sheet.meter.calls.len();
        sheet.meter.calls.extend(local.meter.calls);
        sheet.over.extend(local.over);
        let last = sheet.meter.calls[start..].last_mut();
        let Some(Opinion {
            effort,
            severity,
            vote,
            rule_id,
            summary,
            evidence,
            is_final,
            ..
        }) = opinion?
        else {
            self.silent.push(voter.to_owned());
            return Ok(());
        };
        if sheet.meter.model.is_none() {
            sheet.meter.model = Some(voter.into());
        }
        let is_review = self.job == Action::Review;
        if !is_review && vote.approve {
            self.severity = serde_json::from_value(severity).ok();
        }
        if !is_review && vote.approve && sheet.meter.effort.is_none() {
            sheet.meter.effort = serde_json::from_value(effort)
                .ok()
                .filter(|level| symbiote_core::knobs::LEVELS.contains(level));
        }
        if is_review && vote.approve && sheet.meter.rule_id.is_none() {
            sheet.meter.rule_id = rule_id.filter(|s| {
                (3..=49).contains(&s.len())
                    && s.as_bytes()[0].is_ascii_lowercase()
                    && s.bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            });
        }
        if let Some(call) = last {
            let word = ["rejected", "approved"][usize::from(vote.approve)];
            call.reason = Some(word.into());
        }
        self.votes.push(vote);
        self.summaries.push(summary);
        self.evidence.extend(evidence);
        self.is_final |= is_final;
        assert_eq!(self.votes.len(), self.summaries.len());
        Ok(())
    }

    fn dispute(&self, target: &str, payload: &mut Value) {
        let ([one, two], [first, second]) = (&self.votes[..], &self.summaries[..]) else {
            return;
        };
        if one.approve == two.approve {
            return;
        }
        assert!(payload.is_object());
        assert!(payload["dispute"].is_null());
        let position = |index: usize| {
            let vote = self.votes[index];
            json!({
                "approve": vote.approve,
                "reason": vote.reason,
                "summary": self.summaries[index],
            })
        };
        let swap = usize::from(dispute_swap(target, first.as_deref(), second.as_deref()));
        payload["dispute"] = json!({
            "instruction": "Two earlier reviewers disagreed. Verify every file and \
                line independently before deciding.",
            "position_a": position(swap),
            "position_b": position(1 - swap),
        });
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
        assert!(votes.len() <= VOTERS_MAX);
        assert_eq!(votes.len(), summaries.len());
        let yes = votes.iter().filter(|vote| vote.approve).count();
        let approved = yes > votes.len() - yes;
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
        let is_yes = matches!(reply, Reply::Judge(true) | Reply::Review(true));
        assert_eq!(is_yes, approved);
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
