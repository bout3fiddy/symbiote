use super::{Observation, REPLAYS, Reply, Step, sample_claim};
use symbiote_core::{
    Action, Candidate, Edit, Outcome, Proof,
    accept::{Gate, may_rerun, may_rerun_main},
    ballot::{Reason, Vote, verdict},
    bug::is_real,
    clean_suite,
    dispatch::{Attempts, CORRECTIONS_MAX, Corrections, Decision, Fault, Flow, is_cut},
    reproduced,
};

pub(super) fn replay() {
    start();
    reproduction();
    repair();
    suites();
    votes();
    disputes();
    dispatch();
    corrections();
    flow();
    rate_limits();
    rechecks();
    reruns();
}

fn reruns() {
    let reruns = |is_main| (1..=9).filter(|&n| may_rerun(n, is_main)).count();
    assert_eq!([false, true].map(reruns), [1, 3], "main gave up too early");
    use Gate::{Failed, Missing, Passed, Running};
    for gate in [Missing, Running, Failed, Passed] {
        for (landing, is_merged, is_free) in [(0, false, true), (1, false, false), (1, true, true)]
        {
            let is_again = may_rerun_main(gate, landing, is_merged);
            assert_eq!(is_again, is_free && gate == Failed, "{gate:?} {landing}");
        }
    }
    use Outcome::{Declined, Duplicate, Interrupted, Landed, NoFinding, NoRepair};
    use Outcome::{Ready, Refuted, Regression, Rejected, Stale, Unproven};
    let unreal = [NoFinding, Duplicate, Unproven, Refuted, Interrupted];
    let real = [
        NoRepair, Regression, Rejected, Stale, Ready, Landed, Declined,
    ];
    assert_eq!(unreal.map(is_real), [false; 5]);
    assert_eq!(real.map(is_real), [true; 7]);
}

fn rechecks() {
    let (claim, edit) = (
        sample_claim(),
        Edit {
            invariant: None,
            test: None,
            edits: vec![],
        },
    );
    let proof = Proof {
        claim: claim.clone(),
        failure: "limit".into(),
        judge_reasons: vec![],
    };
    let fix = Candidate {
        proof: proof.clone(),
        edit,
    };
    let fails = || std::array::from_fn(|_| Observation::Assertion(proof.failure.clone()));
    let passes = || std::array::from_fn(|_| Observation::Pass);
    let verified = |checks| Reply::Verify {
        checks,
        probes: passes(),
    };
    let steps = || {
        let own = [Step::Verify, Step::Review, Step::Publish].map(|step| step(fix.clone()));
        let ends = [Outcome::Stale, Outcome::Rejected, Outcome::Ready].map(Step::Stop);
        let foreign = [
            Step::Hunt,
            Step::Judge(proof.clone()),
            Step::Repair(proof.clone()),
        ];
        own.into_iter().chain(ends).chain(foreign)
    };
    for is_touched in [false, true] {
        for (step, reply, is_good) in [
            (Step::Prove(claim.clone()), Reply::Prove(fails()), true),
            (Step::Prove(claim.clone()), Reply::Prove(passes()), false),
            (Step::Verify(fix.clone()), verified(true), true),
            (Step::Verify(fix.clone()), verified(false), false),
            (Step::Review(fix.clone()), Reply::Review(true), true),
            (Step::Review(fix.clone()), Reply::Review(false), false),
        ] {
            let done = step.action().map(|action| (action, is_good));
            let is_never = matches!(step, Step::Review(_)) && !is_touched;
            let next = step.recheck(reply, &fix, is_touched);
            let next = next.expect("a reply to its own step");
            for other in steps() {
                let is_next = other == next && !(is_never && is_good);
                assert_eq!(
                    other.follows(done, is_touched),
                    is_next,
                    "{other:?} {done:?}"
                );
            }
            let first = Step::Prove(claim.clone());
            assert!(!first.follows(done, is_touched), "back after {done:?}");
        }
        assert!(Step::Prove(claim.clone()).follows(None, is_touched));
        assert!(steps().all(|step| !step.follows(None, is_touched)));
    }
}

fn start() {
    assert_eq!(Step::start(true), Step::Baseline);
    assert_eq!(Step::start(false), Step::Hunt);
    let known = Step::Prove(sample_claim());
    assert_eq!(known.claim(), Some(&sample_claim()));
    assert!(Step::Hunt.claim().is_none());
    assert!(known.clone().advance(Reply::Baseline).is_err());
    let back = Step::Baseline.advance(Reply::Recurrence(sample_claim()));
    assert_eq!(back, Ok(known), "a bug that came back was not proved");
}

fn reproduction() {
    let repeated = || std::array::from_fn(|_| Observation::Assertion("limit".into()));
    assert_eq!(reproduced(&repeated()), Some("limit"));
    let empty = std::array::from_fn(|_| Observation::Assertion(String::new()));
    assert_eq!(reproduced(&empty), None);
    for index in 0..REPLAYS {
        let mut probes = repeated();
        probes[index] = Observation::Other;
        assert_eq!(reproduced(&probes), None);
        probes[index] = Observation::Assertion("different".into());
        assert_eq!(reproduced(&probes), None);
        probes[index] = Observation::Pass;
        assert_eq!(reproduced(&probes), None);
    }
}

fn repair() {
    assert!(Reply::Repair(None).repair_failed());
    assert!(Reply::Review(false).repair_failed());
    assert!(!Reply::Review(true).repair_failed());
    assert!(!Reply::Judge(false).repair_failed());
    assert!(!Reply::InvalidProbe.repair_failed());
    let passes = || std::array::from_fn(|_| Observation::Pass);
    assert!(
        !Reply::Verify {
            checks: true,
            probes: passes()
        }
        .repair_failed()
    );
    assert!(
        Reply::Verify {
            checks: false,
            probes: passes()
        }
        .repair_failed()
    );
    for index in 0..REPLAYS {
        let mut probes = passes();
        probes[index] = Observation::Other;
        assert!(
            Reply::Verify {
                checks: true,
                probes
            }
            .repair_failed()
        );
    }
}

fn suites() {
    assert!(!clean_suite(false, std::iter::empty()));
    assert!(clean_suite(false, [0].into_iter()));
    assert!(clean_suite(false, [0, 0, 0].into_iter()));
    assert!(!clean_suite(true, [0, 0, 0].into_iter()));
    for index in 0..3 {
        for failure in [-1, 1, 124] {
            let mut codes = [0; 3];
            codes[index] = failure;
            assert!(!clean_suite(false, codes.into_iter()));
            assert!(!clean_suite(true, codes.into_iter()));
        }
    }
}

fn disputes() {
    use Reason::{SourcesDisagree, WrongBehavior, WrongInvariant};
    for (reasons, said) in [
        ([SourcesDisagree; 2], Reply::SourcesDisagree),
        ([WrongInvariant, SourcesDisagree], Reply::SourcesDisagree),
        ([SourcesDisagree, WrongBehavior], Reply::Judge(false)),
    ] {
        let votes = reasons.map(|reason| Vote {
            approve: false,
            reason: Some(reason),
        });
        assert_eq!(verdict(Action::Judge, &votes), Some(said), "{reasons:?}");
    }
}

fn votes() {
    use Reason::{
        Ambiguous, Duplicate, InvalidProbe, Overfit, Supported, WrongBehavior, WrongInvariant,
    };
    use Reply::{Judge, JudgeDuplicate, Review};
    let cast = |&reason: &Reason| Vote {
        approve: reason == Supported,
        reason: Some(reason),
    };
    for (reasons, judged, reviewed) in [
        (vec![], None, None),
        (vec![Supported], Some(Judge(true)), None),
        (vec![Ambiguous], None, None),
        (vec![Ambiguous, Supported], None, None),
        (vec![Supported; 2], Some(Judge(true)), Some(Review(true))),
        (
            vec![Overfit, Supported, Supported],
            Some(Judge(true)),
            Some(Review(true)),
        ),
        (
            vec![WrongBehavior, Supported, Overfit],
            Some(Judge(false)),
            Some(Review(false)),
        ),
        (
            vec![WrongBehavior; 2],
            Some(Judge(false)),
            Some(Judge(false)),
        ),
        (
            vec![WrongInvariant; 2],
            Some(Reply::WrongInvariant),
            Some(Reply::WrongInvariant),
        ),
        (
            vec![WrongInvariant, WrongBehavior],
            Some(Judge(false)),
            Some(Review(false)),
        ),
        (
            vec![Duplicate; 2],
            Some(JudgeDuplicate),
            Some(Review(false)),
        ),
        (
            vec![InvalidProbe, Supported, InvalidProbe],
            Some(Reply::InvalidProbe),
            Some(Reply::InvalidProbe),
        ),
    ] {
        let votes: Vec<_> = reasons.iter().map(cast).collect();
        assert_eq!(verdict(Action::Judge, &votes), judged, "{reasons:?}");
        assert_eq!(verdict(Action::Review, &votes), reviewed, "{reasons:?}");
        for mut vote in votes {
            assert!(vote.is_valid());
            vote.approve = !vote.approve;
            assert!(!vote.is_valid(), "a vote against its own reason");
            vote.reason = None;
            assert!(vote.is_valid());
        }
    }
}

fn corrections() {
    let mut told = Corrections::default();
    assert!(!told.is_any());
    let mut asked = |is_silent| (0..9).filter(|_| told.ask_again(is_silent)).count();
    assert_eq!(asked(true), 2, "asked a silent model on and on");
    assert_eq!(asked(false), CORRECTIONS_MAX - 2, "corrected on and on");
    assert_eq!(asked(true), 0);
    assert!(told.is_any());
    let reads = [false, false, true, false, false, false];
    let went_on = reads.map(|is_useful| told.read_on(is_useful));
    assert_eq!(went_on, [true, true, true, true, true, false]);
}

fn dispatch() {
    for fault in [Fault::Lost, Fault::Capacity] {
        let mut attempts = Attempts::default();
        assert_eq!(attempts.decide(fault), Decision::RetryAfter(2));
        assert_eq!(attempts.decide(fault), Decision::RetryAfter(4));
        assert_eq!(attempts.decide(fault), Decision::HandOver);
        assert_eq!(
            attempts.decide(Fault::UnsupportedHistory),
            Decision::HandOver
        );
    }
    let mut history = Attempts::default();
    assert_eq!(
        history.decide(Fault::UnsupportedHistory),
        Decision::RemoveHistory
    );
    assert_eq!(
        history.decide(Fault::UnsupportedHistory),
        Decision::HandOver
    );
    let mut failed = Attempts::default();
    assert_eq!(failed.decide(Fault::Rejected), Decision::HandOver);
    assert_eq!(failed.decide(Fault::Capacity), Decision::HandOver);
}

fn flow() {
    for (sent_bytes, first_ms, tokens_per_sec, cut, why) in [
        (0, 140_000, 11, Some(45), "waited for a stalled model"),
        (0, 40_000, 11, Some(62), "waited for a slow answer"),
        (0, 40_000, 24, None, "took a working model's place"),
        (900_000, 100_000, 200, None, "gave no time to read"),
        (900_000, 200_000, 200, Some(135), "gave too long to read"),
    ] {
        let mut flow = Flow::new(sent_bytes);
        let at = (0..=600_000).step_by(1_000).find(|&now: &u64| {
            let secs = now.saturating_sub(first_ms) as usize / 1_000;
            flow.stalled(secs * tokens_per_sec * 7 / 2, now)
        });
        assert!(flow.first_ms.is_none_or(|first| first >= first_ms));
        assert_eq!(at.map(|ms| ms / 1_000), cut, "{why}");
    }
    for (stopped, moot, is_followup, cut, why) in [
        (false, false, false, false, "cut an answer still wanted"),
        (
            false,
            true,
            false,
            true,
            "waited for an answer nobody needs",
        ),
        (
            false,
            true,
            true,
            false,
            "paid the full price to cut a conversation",
        ),
        (true, false, true, true, "held up a stop"),
    ] {
        assert_eq!(is_cut(stopped, moot, is_followup), cut, "{why}");
    }
    let mut silent = Flow::new(0);
    assert!(!silent.stalled(90_000, 20_000));
    assert!(!silent.stalled(90_010, 65_199));
    assert!(silent.stalled(90_010, 65_200), "sat through a silence");
    assert_eq!(silent.first_ms, Some(20_000));
}

fn rate_limits() {
    for (asked_secs, retries, waited_secs, why) in [
        (0, 41, 861, "dropped paid work over a short refusal"),
        (30, 22, 891, "gave up before the wait was used"),
        (900, 1, 900, "refused the longest wait"),
        (901, 0, 0, "waited longer than allowed"),
        (u64::MAX, 0, 0, "waited forever"),
    ] {
        let mut attempts = Attempts::default();
        let mut delays = Vec::new();
        while let Decision::RetryAfter(secs) = attempts.decide(Fault::RateLimited(asked_secs)) {
            delays.push(secs);
        }
        assert!(delays.is_sorted_by(|a, b| a < b), "kept knocking");
        assert_eq!(delays.len(), retries, "{why}");
        assert_eq!(delays.iter().sum::<u64>(), waited_secs, "{why}");
        assert_eq!(attempts.decide(Fault::RateLimited(0)), Decision::HandOver);
    }
}
