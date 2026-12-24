use symbiote_core::Outcome;
use symbiote_core::schedule::{
    Backoff, Batch, Completion, CutOff, READY_QUEUE_MAX, Unfinished, WORKERS_MAX, after_batch,
};

pub(super) fn replay() {
    delivery();
    delivery_retry();
    held();
    cut_offs();
    let mut batch = Batch::default();
    assert!(!batch.start(0));
    assert!(!batch.start(WORKERS_MAX + 1));
    assert!(batch.full(true, 0, u32::MAX));
    assert!(batch.full(false, READY_QUEUE_MAX, 1));
    assert!(!batch.full(false, READY_QUEUE_MAX - 1, 1));
    for pending in 1..=WORKERS_MAX {
        assert!(batch.start(WORKERS_MAX));
        assert_eq!(batch.active(), pending);
        assert!(batch.full(false, 0, pending as u32));
        assert!(!batch.start(pending));
    }
    batch.finish(Some(Outcome::Interrupted));
    batch.finish(Some(Outcome::Interrupted));
    batch.finish(Some(Outcome::Ready));
    assert!(!batch.draining());
    for _ in 0..3 {
        batch.finish(Some(Outcome::Interrupted));
    }
    assert!(batch.draining());
    assert!(!batch.start(WORKERS_MAX));
    while batch.active() > 0 {
        batch.finish(Some(Outcome::NoFinding));
    }
    assert_eq!(batch.completion(), Some(Completion::Ready));

    let mut interrupted = Batch::default();
    assert!(interrupted.start(1));
    interrupted.finish(None);
    assert!(interrupted.draining());
    assert_eq!(interrupted.completion(), None);

    let mut partial = Batch::default();
    assert!(partial.start(2));
    assert!(partial.start(2));
    partial.finish(None);
    assert!(!partial.start(2));
    partial.finish(Some(Outcome::Ready));
    assert_eq!(partial.completion(), Some(Completion::Ready));

    let mut backoff = Backoff::default();
    for seconds in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 600, 600] {
        assert_eq!(backoff.delay(None), seconds);
    }
    assert_eq!(backoff.delay(Some(900)), 900);
    assert_eq!(backoff.delay(None), 1);
    let planned = |done| after_batch(done, 60).1;
    assert_eq!(planned(Some(Completion::Ready)), Some(0));
    assert_eq!(planned(Some(Completion::Complete)), Some(60));
    assert_eq!(planned(Some(Completion::Interrupted)), None);
    assert_eq!(planned(None), None);
}

pub(super) fn delivery() {
    use symbiote_core::schedule::{DELIVERY_WAIT_SECS, advance_delivery, delay};
    for immediate in [false, true] {
        assert_eq!(delay(90, false, immediate), 90);
        assert_eq!(delay(0, true, immediate), 0);
    }
    assert_eq!(delay(90, true, true), 0);
    assert_eq!(delay(90, true, false), DELIVERY_WAIT_SECS);
    assert_eq!(delay(3, true, false), 3);
    for changed in [false, true] {
        for preparing in [false, true] {
            assert!(advance_delivery(1, 2, preparing, changed));
            assert_eq!(
                advance_delivery(1, 1, preparing, changed),
                preparing && changed
            );
        }
    }
}

fn held() {
    use symbiote_core::schedule::hold;
    let full = READY_QUEUE_MAX;
    let reason = |suspended, delivering, queued, waiting| {
        hold(suspended, delivering, queued, waiting).map(|(reason, _)| reason)
    };
    assert_eq!(reason(true, true, full, full), Some("delivery_suspended"));
    assert_eq!(reason(false, true, full, 0), Some("delivery_waiting"));
    assert_eq!(reason(false, false, full, 0), None);
    assert_eq!(reason(false, false, 0, full), Some("fixes_waiting"));
    assert_eq!(reason(false, true, full - 1, full - 1), None);
}

fn delivery_retry() {
    use symbiote_core::schedule::{DELIVERY_WAIT_SECS, DeliveryCheck, RESUME_SECS, sync_due};
    assert!(
        sync_due(true, true, Some(RESUME_SECS)),
        "a paused main waits"
    );
    assert!(!sync_due(true, true, Some(RESUME_SECS - 1)));
    assert!(sync_due(false, false, None) && !sync_due(false, false, Some(RESUME_SECS)));
    assert!(!sync_due(false, true, None), "a delivery syncs by itself");
    let failed = DeliveryCheck::record(1, &Err::<(), _>("unavailable"));
    assert_eq!(failed, DeliveryCheck::Failed(1));
    for elapsed in 0..DELIVERY_WAIT_SECS {
        assert!(failed.defer(1, elapsed));
        assert!(!failed.defer(2, elapsed));
    }
    assert!(!failed.defer(1, DELIVERY_WAIT_SECS));
    let recovered = DeliveryCheck::record(1, &Ok::<_, ()>(()));
    assert_eq!(recovered, DeliveryCheck::Checked(1));
    assert!(recovered.defer(1, 0));
    assert!(!recovered.defer(2, 0));
    assert!(!recovered.defer(1, DELIVERY_WAIT_SECS));
}

fn cut_offs() {
    use CutOff::{Failed, Killed, Unpriced};
    let now = 5_000;
    let once = |left: Unfinished, by: &CutOff| left.cut_off(*by);
    for (cuts, cut_offs, after_ms) in [
        (&[Failed(now)][..], 1, now + 60_000),
        (&[Failed(now); 2], 2, now + 600_000),
        (&[Failed(now); 3], 3, now),
        (&[Failed(now), Killed], 2, 0),
        (&[Killed; 2], 2, 0),
        (&[Killed; 4], 3, 0),
        (&[Unpriced], 3, 0),
        (&[Killed, Unpriced], 3, 0),
    ] {
        let first = Unfinished {
            id: 7,
            ..Unfinished::default()
        };
        assert!(!first.is_given_up());
        let left = cuts.iter().fold(first, once);
        let told = (left.id, left.cut_offs, left.after_ms);
        assert_eq!(told, (7, cut_offs, after_ms), "{cuts:?}");
        assert_eq!(left.is_given_up(), cut_offs == 3, "{cuts:?}");
    }
}
