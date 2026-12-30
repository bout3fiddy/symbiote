use super::{Observation, REPLAYS, Reply, Step, sample_claim};
use symbiote_core::{
    Action, Candidate, Change, Edit, FileEdit, Outcome, Proof, Update,
    accept::may_rerun,
    ballot::{Reason, Vote, verdict},
    bug::is_real,
    clean_suite,
    dispatch::{Attempts, CORRECTIONS_MAX, Corrections, Decision, Fault, Flow},
    pile::{Listed, Part},
    reproduced,
};

pub(super) fn replay() {
    start();
    reproduction();
    repair();
    lists();
    retries();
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
    let reruns = (1..=9).filter(|&n| may_rerun(n)).count();
    assert_eq!(reruns, 3, "main gave up too early");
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
    use Action::{Prove, Review, Verify};
    let claim = sample_claim();
    let proof = Proof {
        claim: claim.clone(),
        failure: "limit".into(),
        judge_reasons: vec![],
        update: None,
        rest: vec![],
    };
    let lost = Step::Stop(Outcome::Stale);
    let tests = [None, Some(""), Some("limit test")];
    let lists = [None, Some(None), Some(Some("own test"))];
    let ways = tests.into_iter().flat_map(|test| {
        let moves = [false, true];
        moves.map(|moved| lists.map(|list| (moved, test, list)))
    });
    for (is_touched, test, list) in ways.flatten() {
        let test = test.map(str::to_owned);
        let part = |test: Option<String>| Part {
            pieces: vec![0],
            test,
            invariant: None,
        };
        let parts = list.map(|own| vec![part(test.clone()), part(own.map(str::to_owned))]);
        let edit = Edit {
            invariant: None,
            test: test.clone(),
            edits: vec![],
            parts: parts.unwrap_or_default(),
        };
        let mut proof = proof.clone();
        proof.rest.extend(list.map(|_| Listed {
            run: 2,
            target: "range.ts".into(),
            proof: proof.clone(),
        }));
        let fix = Candidate { proof, edit };
        let checked = match is_touched {
            true => Step::Review(fix.clone()),
            false => Step::Publish(fix.clone()),
        };
        let is_kept = list.is_none_or(|own| own.is_some());
        let first = match test.as_deref() {
            Some("limit test") if !is_touched && is_kept => checked.clone(),
            _ => Step::Prove(claim.clone()),
        };
        for (done, next) in [
            (None, first),
            (Some((Prove, true)), Step::Verify(fix.clone())),
            (Some((Prove, false)), lost.clone()),
            (Some((Verify, true)), checked),
            (Some((Verify, false)), lost.clone()),
            (Some((Review, true)), Step::Publish(fix.clone())),
            (Some((Review, false)), Step::Stop(Outcome::Rejected)),
        ] {
            let told = Step::after_recheck(fix.clone(), done, is_touched);
            assert_eq!(
                told, next,
                "{done:?}, touched: {is_touched:?}, {test:?}, {list:?}"
            );
        }
        moved_update(fix, is_touched);
    }
}

fn moved_update(mut fix: Candidate, is_touched: bool) {
    assert!(fix.proof.update.is_none());
    fix.proof.update = Some(Box::new(sample_change()));
    let next = match is_touched {
        true => Step::Verify(fix.clone()),
        false => Step::Publish(fix.clone()),
    };
    assert_eq!(Step::after_recheck(fix, None, is_touched), next);
}

fn sample_change() -> Change {
    let own = |text: &str| text.to_owned();
    Change {
        update: Update {
            ids: vec![],
            package: own("zod"),
            from: own("1.0.0"),
            to: own("1.0.1"),
            lockfile: own("bun.lock"),
            manifest: own("package.json"),
            section: own("dependencies"),
            lock: own("lock"),
        },
        integrity: own("sha512-zod"),
        published: own("2026-01-01"),
        resolved: own("zod@1.0.1"),
    }
}

fn start() {
    assert_eq!(Step::start(true), Step::Baseline);
    assert_eq!(Step::start(false), Step::Hunt);
    let known = Step::Prove(sample_claim());
    assert_eq!(known.claim(), Some(&sample_claim()));
    assert!(Step::Hunt.claim().is_none());
    assert!(known.clone().advance(Reply::Baseline).is_err());
    let back = Reply::Recurrence(sample_claim());
    for (step, reply) in [(Step::Baseline, back), (Step::Hunt, Reply::Listed)] {
        let next = step.advance(reply);
        assert_eq!(next, Ok(Step::Stop(Outcome::Written)), "it went on");
    }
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
    use Reason::{Ambiguous, InvalidProbe, Overfit, Supported, WrongBehavior, WrongInvariant};
    use Reply::{Judge, Review};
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

const RULES: [&str; 3] = ["rule 0", "rule 1", "rule 2"];

fn list(pieces: [&[usize]; 3]) -> Candidate {
    let proof = |nr: usize| Proof {
        claim: symbiote_core::Claim {
            title: format!("bug {nr}"),
            ..sample_claim()
        },
        failure: "limit".into(),
        judge_reasons: vec![],
        update: None,
        rest: vec![],
    };
    let rest = [1, 2].map(|nr| Listed {
        run: nr as u64 + 1,
        target: "one.ts".into(),
        proof: proof(nr),
    });
    let edits = ["one", "two", "three", "shared"].map(|word| FileEdit {
        path: "one.ts".into(),
        before: word.into(),
        after: format!("new {word}"),
    });
    let parts = pieces.iter().enumerate().map(|(nr, pieces)| Part {
        pieces: pieces.to_vec(),
        test: Some(format!("test {nr}")),
        invariant: Some(format!("rule {nr}")),
    });
    Candidate {
        proof: Proof {
            rest: rest.into(),
            ..proof(0)
        },
        edit: Edit {
            invariant: Some("rule 0".into()),
            test: Some("test 0".into()),
            edits: edits.into(),
            parts: parts.collect(),
        },
    }
}

fn retries() {
    use symbiote_core::Severity::{Critical, Low};
    for (harm, due) in [(Low, 2), (Critical, 5)] {
        let mut proof = list([&[0], &[1], &[2]]).proof;
        proof.claim.severity = Some(Low);
        proof.rest[0].proof.claim.severity = Some(Low);
        proof.rest[1].proof.claim.severity = Some(harm);
        let step = Step::Repair(proof);
        let mut known = symbiote_core::Retries::default();
        let again = || known.correction(&step, &Reply::Repair(None));
        let drafts = 1 + std::iter::from_fn(again).count();
        assert_eq!(drafts, due, "{harm:?} did not set the limit");
    }
}

fn lists() {
    let whole = list([&[0, 3], &[1, 3], &[2, 3]]);
    assert!(whole.edit.is_split(3) && !whole.edit.is_split(2));
    let own = |nr: usize| whole.of(nr).edit.invariant;
    assert_eq!([0, 1, 2].map(own), RULES.map(|rule| Some(rule.into())));
    let part = |refused: &[usize], fits| {
        let refused = refused.to_vec();
        let reply = Reply::Parted { refused, fits };
        Step::Review(whole.clone()).advance(reply)
    };
    assert!(matches!(part(&[1], true), Ok(Step::Verify(left)) if left.edit.edits.len() == 3));
    assert_eq!(part(&[0, 1, 2], true), Ok(Step::Stop(Outcome::Rejected)));
    let whole = list([&[0], &[1, 3], &[2]]);
    let left = Step::Review(whole.clone()).advance(Reply::Parted {
        refused: vec![0],
        fits: true,
    });
    let Ok(Step::Verify(left)) = left else {
        panic!("not checked again without the refused part")
    };
    assert_eq!(left.proof.claim.title, "bug 1", "the first bug is special");
    let words: Vec<_> = left.edit.edits.iter().map(|edit| &*edit.before).collect();
    assert_eq!(words, ["two", "three", "shared"]);
    assert_eq!(left.edit.tests(), ["test 1", "test 2"]);
    assert_eq!(left.edit.invariant.as_deref(), Some(RULES[1]));
    assert_eq!(left.edit.parts[0].pieces, [0, 2]);
    let pass = || Reply::Verify {
        checks: true,
        probes: std::array::from_fn(|_| Observation::Pass),
    };
    let mut old = serde_json::json!(Step::Verify(left.clone()));
    old["verify"]["is_read"] = true.into();
    let old: Step = serde_json::from_value(old).expect("a step saved before");
    assert_eq!(old.advance(pass()), Ok(Step::Review(left)), "unread");
    for nr in 0..3 {
        let own = whole.of(nr);
        assert!(own.proof.rest.is_empty() && own.edit.parts.is_empty());
        assert_eq!(own.proof.claim.title, format!("bug {nr}"));
        assert_eq!(own.edit.edits.len(), [1, 2, 1][nr]);
        assert_eq!(own.edit.invariant.as_deref(), Some(RULES[nr]));
    }
    let mut shared = list([&[0, 3], &[1, 3], &[2, 3]]).edit;
    let blocks = ["import x", "test 0 a", "test 1 b", "test 2 c", "old end"];
    shared.edits[3].before = "old end".into();
    shared.edits[3].after = blocks.join("\n\n");
    let split = shared.by_test();
    let own: Vec<_> = split.parts.iter().map(|part| &*part.pieces).collect();
    assert_eq!(own, [[0, 4], [1, 5], [2, 6]], "{:?}", split.edits);
    assert_eq!(split.edits[4].after, "test 0 a\n\nold end");
}
