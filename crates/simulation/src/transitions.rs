use super::{Observation, REPLAYS, Reply, Step, sample_claim};
use symbiote_core::{
    accept::may_rerun,
    clean_suite,
    dispatch::{Attempts, Decision, Fault, Flow, is_cut, is_resting, lag_ms},
    reproduced,
};

pub(super) fn replay() {
    start();
    reproduction();
    repair();
    suites();
    dispatch();
    flow();
    rate_limits();
    let reruns = |is_main| (1..=9).filter(|&n| may_rerun(n, is_main)).count();
    assert_eq!([false, true].map(reruns), [1, 3], "main gave up too early");
}

fn start() {
    assert_eq!(Step::start(None, true), Step::Baseline);
    assert_eq!(Step::start(None, false), Step::Hunt);
    for guards in [true, false] {
        let start = Step::start(Some(sample_claim()), guards);
        assert_eq!(start, Step::Prove(sample_claim()));
        assert!(start.advance(Reply::Baseline(true)).is_err());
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

fn dispatch() {
    let mut held = Attempts::default();
    assert_eq!(held.decide(Fault::Unknown), Decision::Hold);
    for fault in [
        Fault::Rejected,
        Fault::Uncharged,
        Fault::UnsupportedHistory,
        Fault::Capacity,
    ] {
        assert_eq!(held.decide(fault), Decision::Hold);
    }
    for fault in [Fault::Uncharged, Fault::Capacity] {
        let mut attempts = Attempts::default();
        assert_eq!(attempts.decide(fault), Decision::RetryAfter(2));
        assert_eq!(attempts.decide(fault), Decision::RetryAfter(4));
        assert_eq!(attempts.decide(fault), Decision::Stop);
        assert_eq!(attempts.decide(Fault::UnsupportedHistory), Decision::Stop);
    }
    let mut history = Attempts::default();
    assert_eq!(
        history.decide(Fault::UnsupportedHistory),
        Decision::RemoveHistory
    );
    assert_eq!(history.decide(Fault::UnsupportedHistory), Decision::Stop);
    let mut failed = Attempts::default();
    assert_eq!(failed.decide(Fault::Rejected), Decision::Stop);
    assert_eq!(failed.decide(Fault::Capacity), Decision::Stop);
}

fn flow() {
    for (sent_bytes, lag_ms, first_ms, tokens_per_sec, cut, why) in [
        (0, 0, 140_000, 11, Some(45), "waited for a stalled model"),
        (0, 0, 40_000, 11, Some(62), "waited for a slow answer"),
        (0, 0, 40_000, 24, None, "took a working model's place"),
        (900_000, 0, 100_000, 200, None, "gave no time to read"),
        (900_000, 0, 200_000, 200, Some(135), "gave too long to read"),
        (0, 30_000, 16_000, 200, Some(15), "forgot an earlier wait"),
        (0, 30_000, 14_000, 24, None, "gave a late model no chance"),
    ] {
        let mut flow = Flow::new(sent_bytes, lag_ms);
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
    let mut silent = Flow::new(0, 0);
    assert!(!silent.stalled(90_000, 20_000));
    assert!(!silent.stalled(90_010, 65_199));
    assert!(silent.stalled(90_010, 65_200), "sat through a silence");
    assert_eq!(silent.first_ms, Some(20_000));
    let mut limping = Flow::new(0, 0);
    assert!(!limping.stalled(350, 44_000));
    let clear_ms = limping.clear_ms(47_000, 1_000_000);
    let later = [0, 300_000, 300_020, 600_000].map(|ms| 1_000_000 + ms);
    let lags = later.map(|now_ms| lag_ms(clear_ms, now_ms));
    assert_eq!(lags, [30_000, 15_000, 14_999, 0]);
    let resting = later.map(|now_ms| is_resting(clear_ms, now_ms));
    assert_eq!(resting, [true, true, false, false], "left out too long");
    let mut recovered = Flow::new(0, 30_000);
    assert!(!recovered.stalled(3_000, 2_000));
    assert_eq!(recovered.clear_ms(2_000, 9), 9, "held a lag against it");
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
        assert_eq!(attempts.decide(Fault::RateLimited(0)), Decision::Stop);
    }
    let mut unknown = Attempts::default();
    assert_eq!(
        unknown.decide(Fault::RateLimited(0)),
        Decision::RetryAfter(1)
    );
    assert_eq!(unknown.decide(Fault::Unknown), Decision::Hold);
    assert_eq!(unknown.decide(Fault::RateLimited(5)), Decision::Hold);
}
