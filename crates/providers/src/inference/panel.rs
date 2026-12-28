use super::context::read_source;
use super::exchange::can_resume;
use super::{Exchange, ModelProvider, SUMMARY_CHARS_MAX, clean_summary};
use crate::catalog::MODELS;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use symbiote_core::ballot::{MAJORITY, VOTERS_MAX, Vote, verdict};
use symbiote_core::intent::says;
use symbiote_core::standing::{Seat, Standings};
use symbiote_core::{Action, Reply, Step, model_family};
use symbiote_engine::{Basis, Origin, Plan, Sheet, Snapshot};

const QUOTE_CHARS_MIN: usize = 12;
const UNQUOTED: &str = "An invariant is only wrong with quotes: rule, words of the invariant, and \
    source, at least 12 characters of its own source (of passage or fixed, if the request has \
    them) that say something else, both copied letter by letter from there. For \
    \"sources_disagree\" source comes from the other document or test, never from program code, \
    and path names it. Something is missing, is not there, or both say the same. Without such \
    words the invariant is right: go on with it as it is.";

struct Ballot {
    job: Action,
    votes: Vec<Vote>,
    summaries: Vec<Option<String>>,
    silent: Vec<String>,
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
    #[serde(flatten)]
    vote: Vote,
    rule_id: Option<String>,
    summary: Option<String>,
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
    let standings = &task.plan.standings;
    let related = sheet.exclude_models.clone();
    let is_review = job == Action::Review;
    let seats = seats(standings, job, &related);
    ensure!(seats >= MAJORITY, "insufficient independent panel");
    let mut begun = begun(task)?;
    let mut heard = if is_review { vec![] } else { related.clone() };
    let mut pick = |seat| {
        let known = begun.pop_front().filter(|voter| !is_kin(voter, &heard));
        let known = known.and_then(|voter| MODELS.iter().find(|model| **model == voter).copied());
        let voter = known.or_else(|| standings.pick(job, seat, MODELS, &heard))?;
        assert!(!heard.iter().any(|known| known == voter));
        heard.push(voter.to_owned());
        let is_related = is_review && is_kin(voter, &related);
        heard.extend(related.iter().filter(|_| is_related).cloned());
        Some(voter)
    };
    let mut ballot = Ballot {
        job,
        votes: Vec::with_capacity(VOTERS_MAX),
        summaries: Vec::with_capacity(VOTERS_MAX),
        silent: Vec::new(),
    };
    let one = pick(ballot.seat()).expect("a voter");
    let two = is_review.then(|| pick(Seat::Trial).expect("a second voter"));
    assert!(two.is_none_or(|two| model_family(two) != model_family(one)));
    let (mut first, mut second) = (Sheet::default(), Sheet::default());
    let (left, right) = match two {
        Some(two) => model.run_parallel(
            |worker| vote(worker, task, one, stage, &mut first),
            |worker| vote(worker, task, two, stage, &mut second),
        ),
        None => (vote(model, task, one, stage, &mut first), None),
    };
    assert!(right.is_some() || second.meter.calls.is_empty());
    let expected = sheet.meter.calls.len() + first.meter.calls.len() + second.meter.calls.len();
    let result = ballot.record(one, left.flatten(), first, sheet);
    let sibling = match two.zip(right) {
        Some((two, right)) => ballot.record(two, right.flatten(), second, sheet),
        None => Ok(()),
    };
    assert_eq!(sheet.meter.calls.len(), expected);
    result.and(sibling)?;
    while verdict(job, &ballot.votes).is_none()
        && let Some(voter) = pick(ballot.seat())
    {
        let mut payload = stage.clone();
        ballot.dispute(&task.plan.target, &mut payload);
        let mut local = Sheet::default();
        let vote = vote(model, task, voter, &payload, &mut local).flatten();
        if let Some(call) = local.meter.calls.first_mut() {
            call.instead_of = ballot.silent.pop();
        }
        ballot.record(voter, vote, local, sheet)?;
    }
    let is_ours = rule_of(task).is_some();
    Ok(match ballot.conclude(sheet)? {
        Reply::WrongInvariant | Reply::SourcesDisagree if !is_ours => Reply::Judge(false),
        reply => reply,
    })
}

fn seats(standings: &Standings, job: Action, related: &[String]) -> usize {
    let [free, all] = [related, &[]].map(|out| standings.line(job, MODELS, out).len());
    assert!(free <= all);
    assert!(all <= MODELS.len());
    free + usize::from(job == Action::Review && all > free)
}

fn is_kin(voter: &str, others: &[String]) -> bool {
    assert!(!voter.is_empty());
    let family = model_family(voter);
    others.iter().any(|other| model_family(other) == family)
}

fn begun(task: Exchange<'_>) -> Result<VecDeque<String>> {
    let known = task.origin.map(Origin::begun).transpose()?;
    let known = known.unwrap_or_default().into_iter();
    assert!(!task.who.is_empty());
    let voters = known.filter_map(|who| {
        let (job, voter) = who.split_once(' ')?;
        (job == task.who).then(|| voter.to_owned())
    });
    let voters: VecDeque<_> = voters.collect();
    assert!(voters.iter().all(|voter| !voter.is_empty()));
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
) -> Result<Result<Value>> {
    assert!(!voter.is_empty());
    assert!(local.meter.calls.is_empty());
    let who = format!("{} {voter}", task.who);
    let task = Exchange {
        id: voter,
        who: &who,
        without: &[],
        stand_in: &|_, _| None,
        ..task
    };
    let outcome = task.checked(model, stage, local, |vote, _, _| {
        Ok(with_quotes(task, vote))
    });
    assert!(
        local
            .meter
            .calls
            .iter()
            .all(|call| call.model.as_deref() == Some(voter))
    );
    match outcome {
        Err(err) if can_resume(&err) => Err(err),
        other => Ok(other.and_then(|vote| vote.map_err(anyhow::Error::msg))),
    }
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
        outcome: Result<Value>,
        local: Sheet,
        sheet: &mut Sheet,
    ) -> Result<()> {
        assert!(self.votes.len() < VOTERS_MAX);
        assert!(!self.silent.iter().any(|known| known == voter));
        let start = sheet.meter.calls.len();
        sheet.meter.calls.extend(local.meter.calls);
        sheet.over.extend(local.over);
        let last = sheet.meter.calls[start..].last_mut();
        let vote = match outcome {
            Ok(v) => v,
            Err(err) if !can_resume(&err) => {
                self.silent.push(voter.to_owned());
                return Ok(());
            }
            Err(err) => return Err(err),
        };

        let opinion = serde_json::from_value::<Opinion>(vote).ok();
        let opinion = opinion.filter(|opinion| opinion.vote.is_valid());
        let Some(Opinion {
            effort,
            vote,
            rule_id,
            summary,
        }) = opinion
        else {
            if let Some(call) = last {
                call.reason = Some("invalid_vote".into());
            }
            self.silent.push(voter.to_owned());
            return Ok(());
        };
        if sheet.meter.model.is_none() {
            sheet.meter.model = Some(voter.into());
        }
        let is_review = self.job == Action::Review;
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
        self.summaries.push(clean_summary(summary));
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
        let Self {
            job,
            votes,
            summaries,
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
        let reason = winners.last().and_then(|(vote, _)| vote.reason);
        sheet.meter.reason = json!(reason).as_str().map(str::to_owned);
        let summaries: Vec<String> = winners.into_iter().filter_map(|(_, said)| said).collect();
        if !summaries.is_empty() {
            let joined = summaries.join(" | ");
            let joined = joined.chars().take(MAJORITY * SUMMARY_CHARS_MAX).collect();
            sheet.meter.summary = Some(joined);
        }
        let reply = verdict(job, &votes).context("unresolved panel")?;
        let is_yes = matches!(reply, Reply::Judge(true) | Reply::Review(true));
        assert_eq!(is_yes, approved);
        if job == Action::Judge && approved {
            sheet.judge_summaries = summaries;
        } else if !approved {
            sheet.correction = Some(json!({"review_summary": summaries}));
        }
        Ok(reply)
    }
}
