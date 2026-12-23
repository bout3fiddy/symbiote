use super::{Observation, REPLAYS, Reply, Step, sample_claim};
use symbiote_core::{
    accept::may_rerun,
    clean_suite,
    dispatch::{Attempts, Decision, Fault, Flow},
    pace::Refusal,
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
    let broken_off = |sent_bytes: usize, first_ms: u64, tokens_per_sec: usize| {
        let mut flow = Flow::new(sent_bytes);
        let at = (0..=600_000).step_by(1_000).find(|&now: &u64| {
            let secs = now.saturating_sub(first_ms) as usize / 1_000;
            flow.stalled(secs * tokens_per_sec * 7 / 2, now)
        });
        assert!(flow.first_ms.is_none_or(|first| first >= first_ms));
        at.map(|ms| ms / 1_000)
    };
    assert_eq!(
        broken_off(0, 140_000, 11),
        Some(45),
        "waited for a stalled model"
    );
    assert_eq!(
        broken_off(0, 40_000, 11),
        Some(86),
        "waited for a slow answer"
    );
    assert_eq!(
        broken_off(0, 40_000, 24),
        None,
        "took a working model's place"
    );
    assert_eq!(
        broken_off(900_000, 100_000, 200),
        None,
        "gave no time to read"
    );
    assert_eq!(broken_off(900_000, 200_000, 200), Some(135));
    let mut silent = Flow::new(0);
    assert!(!silent.stalled(90_000, 20_000));
    assert!(!silent.stalled(90_010, 64_999));
    assert!(silent.stalled(90_010, 65_000), "sat through a silence");
    assert_eq!(silent.first_ms, Some(20_000));
}

fn rate_limits() {
    let mut attempts = Attempts::default();
    let fault = |seconds| Fault::RateLimited(Refusal::Concurrency, seconds);
    assert_eq!(attempts.decide(fault(901)), Decision::Stop);
    assert_eq!(attempts.decide(fault(0)), Decision::Stop);
    let mut allowed = Attempts::default();
    assert_eq!(allowed.decide(fault(0)), Decision::RetryAfter(1));
    assert_eq!(allowed.decide(fault(900)), Decision::RetryAfter(900));
    assert_eq!(allowed.decide(Fault::Unknown), Decision::Hold);
    assert_eq!(allowed.decide(fault(5)), Decision::Hold);
}
