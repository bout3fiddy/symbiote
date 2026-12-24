use super::{Exchange, ModelProvider, SUMMARY_CHARS_MAX, clean_summary};
use crate::catalog::{JUDGES, REVIEWERS, panel, resolve};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use symbiote_core::{Reply, Step};
use symbiote_engine::{BudgetStop, Sheet};

const VOTERS_MAX: usize = 3;
const MAJORITY: usize = 2;
const _: () = {
    assert!(MAJORITY * 2 > VOTERS_MAX);
    assert!(MAJORITY <= VOTERS_MAX);
};

#[derive(Default)]
struct Ballot {
    votes: [usize; 2],
    recorded: Vec<(bool, Option<String>, Option<String>)>,
}

#[derive(Deserialize)]
struct Vote {
    approve: bool,
    reason: Option<String>,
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
    let mut voters = panel(&sheet.exclude_models);
    ensure!(voters.len() >= VOTERS_MAX, "insufficient independent panel");
    let is_review = matches!(step, Step::Review(_));
    assert!(is_review || matches!(step, Step::Judge(_)));
    let order = if is_review { REVIEWERS } else { JUDGES };
    voters.sort_by_cached_key(|id| {
        let seat = order.iter().position(|other| other == id);
        (seat.is_none(), model.is_resting(id), seat)
    });
    assert!(voters.is_sorted_by_key(|id| !order.contains(id)));
    assert_ne!(voters[0], voters[1]);
    let mut ballot = Ballot::default();
    let mut earlier = std::mem::take(&mut sheet.panel);
    let mut seat = |voter: &str| Sheet {
        thread: earlier.extract_if(.., |(id, _)| id == voter).next(),
        ..Default::default()
    };
    let mut first = seat(voters[0]);
    let mut second = seat(voters[1]);
    let (left, right) = if is_review {
        model.run_parallel(
            |worker| vote(worker, task, voters[0], stage, &mut first),
            |worker| vote(worker, task, voters[1], stage, &mut second),
        )
    } else {
        (vote(model, task, voters[0], stage, &mut first), None)
    };
    assert!(right.is_some() || second.meter.calls.is_empty());
    let expected = sheet.meter.calls.len() + first.meter.calls.len() + second.meter.calls.len();
    let result = ballot.record(is_review, voters[0], left.flatten(), first, sheet);
    let sibling = match right {
        Some(right) => ballot.record(is_review, voters[1], right.flatten(), second, sheet),
        None => Ok(()),
    };
    assert_eq!(sheet.meter.calls.len(), expected);
    if let Err(error) = sibling
        && (result.is_ok() || BudgetStop::is_unknown(&error))
    {
        return Err(error);
    }
    result?;
    for &voter in &voters[1 + usize::from(is_review)..] {
        if ballot.recorded.len() >= VOTERS_MAX || ballot.settled(is_review) {
            break;
        }
        let mut payload = stage.clone();
        ballot.dispute(&task.plan.target, &mut payload);
        let mut local = seat(voter);
        let vote = vote(model, task, voter, &payload, &mut local).flatten();
        ballot.record(is_review, voter, vote, local, sheet)?;
    }
    ballot.conclude(step, sheet)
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
    let mut payload = stage.clone();
    payload["model_discipline"] = json!(
        resolve(voter)
            .expect("registered panel member")
            .discipline()
    );
    let task = Exchange {
        id: voter,
        spares: &[],
        ..task
    };
    let outcome = task.run(model, &payload, local);
    assert!(
        local
            .meter
            .calls
            .iter()
            .all(|call| call.model.as_deref() == Some(voter))
    );
    match outcome {
        Err(err) if err.is::<BudgetStop>() => Err(err),
        other => Ok(other),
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

impl Vote {
    fn valid(&self) -> bool {
        let Some(reason) = &self.reason else {
            return true;
        };
        if self.approve {
            reason == "supported"
        } else {
            matches!(
                reason.as_str(),
                "ambiguous"
                    | "wrong_behavior"
                    | "overfit"
                    | "regression"
                    | "incomplete"
                    | "duplicate"
                    | "invalid_probe"
            )
        }
    }
}

impl Ballot {
    fn settled(&self, is_review: bool) -> bool {
        self.votes.contains(&MAJORITY) || !is_review && self.votes == [0, 1]
    }

    fn record(
        &mut self,
        is_review: bool,
        voter: &str,
        outcome: Result<Value>,
        local: Sheet,
        sheet: &mut Sheet,
    ) -> Result<()> {
        assert!(self.recorded.len() < VOTERS_MAX);
        let start = sheet.meter.calls.len();
        sheet.meter.calls.extend(local.meter.calls);
        sheet.panel.extend(local.thread);
        let last = sheet.meter.calls[start..].last_mut();
        let vote = match outcome {
            Ok(v) => v,
            Err(err) if err.downcast_ref::<BudgetStop>().is_none() => {
                if let Some(call) = last
                    && call.reason.is_none()
                {
                    call.reason = Some("voter_skipped".into());
                }
                return Ok(());
            }
            Err(err) => return Err(err),
        };

        let Some(v) = serde_json::from_value::<Vote>(vote)
            .ok()
            .filter(Vote::valid)
        else {
            if let Some(call) = last {
                call.reason = Some("invalid_vote".into());
            }
            return Ok(());
        };
        if sheet.meter.model.is_none() {
            sheet.meter.model = Some(voter.into());
        }
        if is_review && v.approve && sheet.meter.rule_id.is_none() {
            sheet.meter.rule_id = v.rule_id.filter(|s| {
                (3..=49).contains(&s.len())
                    && s.as_bytes()[0].is_ascii_lowercase()
                    && s.bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            });
        }
        if let Some(call) = last {
            call.reason = Some(if v.approve { "approved" } else { "rejected" }.into());
        }
        let summary = clean_summary(v.summary);
        self.recorded.push((v.approve, v.reason, summary));
        self.votes[usize::from(v.approve)] += 1;
        if let Some(moot) = &sheet.moot {
            moot.fetch_or(!v.approve, Ordering::Relaxed);
        }

        assert_eq!(self.votes.iter().sum::<usize>(), self.recorded.len());
        assert!(self.votes.iter().all(|count| *count <= MAJORITY));
        Ok(())
    }

    fn dispute(&self, target: &str, payload: &mut Value) {
        let Self { recorded, votes } = self;
        if recorded.len() == 2
            && votes == &[1, 1]
            && let Some(obj) = payload.as_object_mut()
        {
            assert_ne!(recorded[0].0, recorded[1].0);
            let swap = dispute_swap(target, recorded[0].2.as_deref(), recorded[1].2.as_deref());
            let (first, second) = if swap {
                (&recorded[1], &recorded[0])
            } else {
                (&recorded[0], &recorded[1])
            };
            obj.insert(
                "dispute".into(),
                json!({
                    "instruction": "Two earlier reviewers disagreed. Verify every file and \
                        line independently before deciding.",
                    "position_a": {
                        "approve": first.0,
                        "reason": first.1,
                        "summary": first.2,
                    },
                    "position_b": {
                        "approve": second.0,
                        "reason": second.1,
                        "summary": second.2,
                    },
                }),
            );
        }
    }

    fn conclude(self, step: &Step, sheet: &mut Sheet) -> Result<Reply> {
        let is_review = matches!(step, Step::Review(_));
        let settled = self.settled(is_review);
        let Self { votes, recorded } = self;
        assert!(recorded.len() <= VOTERS_MAX);
        let approved = votes[1] > votes[0];
        sheet.meter.reason = recorded
            .iter()
            .rev()
            .find(|(ok, _, _)| *ok == approved)
            .and_then(|(_, reason, _)| reason.clone());
        let majority_summaries: Vec<String> = recorded
            .iter()
            .filter(|(ok, _, _)| *ok == approved)
            .filter_map(|(_, _, s)| s.clone())
            .collect();
        if !majority_summaries.is_empty() {
            let joined: String = majority_summaries
                .join(" | ")
                .chars()
                .take(MAJORITY * SUMMARY_CHARS_MAX)
                .collect();
            sheet.meter.summary = Some(joined);
        }
        ensure!(settled, "unresolved panel");
        assert!(votes[usize::from(approved)] > usize::from(is_review || !approved));
        if !is_review && approved {
            sheet.judge_summaries = majority_summaries;
        } else if is_review && !approved && !majority_summaries.is_empty() {
            sheet.correction = Some(json!({"review_summary": majority_summaries}));
        }
        let agreed = |word: &str| {
            let votes = recorded.iter().filter(|(ok, _, _)| !ok);
            votes.filter(|v| v.1.as_deref() == Some(word)).count() >= MAJORITY
        };
        Ok(if agreed("invalid_probe") {
            Reply::InvalidProbe
        } else if !is_review && agreed("duplicate") {
            Reply::JudgeDuplicate
        } else if !is_review || agreed("wrong_behavior") {
            Reply::Judge(approved)
        } else {
            Reply::Review(approved)
        })
    }
}
