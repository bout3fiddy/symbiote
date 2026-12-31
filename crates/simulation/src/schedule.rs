use symbiote_core::pile::{Collected, LISTED_MAX, Left, Why, chunk};
use symbiote_core::schedule::{
    Backoff, Batch, Completion, CutOff, Hunts, Places, Unfinished, WORKERS_MAX, after_batch,
    ordinary_turn,
};
use symbiote_core::{Action, Outcome, Severity, Stage};

pub(super) fn replay() {
    delivery();
    delivery_retry();
    cut_offs();
    hunting_share();
    bottleneck();
    assert_eq!(review_backlog(false), [0, 2, 4, 4, 4, 4, 4, 3]);
    assert_eq!(review_backlog(true), [0, 1, 2, 2, 1, 0, 0, 0]);
    batch_limits();
    crowded_wave();
    check_pressure();
    recheck_turns();
    delayed_peaks();
    queue_pressure();
    predicted_visits();
    retry_delays();
}

fn recheck_turns() {
    use symbiote_core::schedule::CheckTurns;

    for slots in 1..=3 {
        let mut turns = CheckTurns::default();
        let mut options = crate::fixture::hunting(0);
        options.can_ask = false;
        let mut ordinary = 0;
        let mut last = false;
        let mut running = std::collections::VecDeque::new();
        for run in 1..=32 {
            if running.len() == slots {
                let (done, _) = running.pop_front().expect("full pool");
                turns.finish(done);
            }
            assert_eq!(turns.starts(), ordinary);
            options.check_turn(turns.starts());
            let recheck = turns.allows(true);
            assert!(!last || !recheck);
            if slots == 1 {
                assert_eq!(recheck, run % 2 == 1);
            }
            if !recheck {
                let action = match options.hunts {
                    Hunts::Follow => Action::Verify,
                    Hunts::Lead => Action::Prove,
                    Hunts::Wait | Hunts::Balance(_) => unreachable!(),
                };
                assert_eq!(
                    action,
                    [Action::Verify, Action::Prove][ordinary as usize % 2]
                );
                assert_eq!(options.turn.is_some(), ordinary % 4 == 3);
                ordinary += 1;
            }
            turns.start(run, recheck);
            running.push_back((run, recheck));
            let mut active = running.iter().filter(|(_, checking)| *checking);
            assert_eq!(turns.active(), active.next().map(|(id, _)| *id));
            assert!(active.next().is_none());
            assert_eq!(turns.allows(false), turns.active().is_none());
            last = recheck;
        }
        assert!((16..32).contains(&ordinary));
        for (run, _) in running {
            turns.finish(run);
        }
        for run in 33..=36 {
            options.check_turn(turns.starts());
            assert!(!options.can_ask);
            assert_eq!(options.checks, Some(true));
            assert!(turns.allows(false));
            turns.start(run, true);
            assert!(!turns.allows(false));
            turns.finish(run);
            assert!(!turns.allows(true));
            assert_eq!(turns.starts(), ordinary);
        }
    }
}

fn predicted_visits() {
    use symbiote_core::schedule::{Load, Pool, Queues, SLOTS, Slot::*};

    let load = Load::of(&[
        (0, 0, 400, 4),
        (1, 1, 240, 4),
        (5, 0, 15, 3),
        (6, 2, 900, 9),
    ]);
    assert_eq!(load.visits(Front, Review, u64::MAX), u64::MAX / 4 * 3 + 2);
    assert_eq!(load.visits(Review, Merge, u64::MAX), u64::MAX);
    assert_eq!(load.visits(Review, Merge, 600), 600);
    assert_eq!(load.visits(Judge, Review, 600), 0);
    let mut line = Queues {
        counts: [[0; 2]; SLOTS],
        rechecks: 0,
        servers: [4, 2, 1],
    };
    line.counts[Prove as usize] = [1, 2];
    line.counts[Review as usize] = [0, 6];
    assert_eq!(load.standing_ms(&line, Pool::Checks), 180);
    assert!(!load.late(&line)[Front as usize]);
    line.counts[Front as usize][1] = 1;
    assert!(load.late(&line)[Front as usize]);
    line.counts[Prove as usize][0] = 0;
    assert!(!line.is_full(Pool::Checks));
    assert!(!load.late(&line)[Front as usize]);
}

fn queue_pressure() {
    use symbiote_core::schedule::{Load, Pool, Queues, SLOTS, Slot::*};

    let load = Load::of(&[
        (0, 0, 50, 1),
        (1, 1, 60, 1),
        (3, 0, 150, 1),
        (4, 1, 40, 1),
        (5, 0, 10, 1),
        (6, 1, 80, 2),
        (6, 2, 900, 3),
    ]);
    let mut line = Queues {
        counts: [[0; 2]; SLOTS],
        rechecks: 1,
        servers: [4, 1, 1],
    };
    line.counts[Prove as usize] = [1, 0];
    assert!(line.is_full(Pool::Checks));
    assert_eq!(load.standing_ms(&line, Pool::Checks), 100);
    assert!(load.late(&line)[Front as usize]);
    line.counts[Merge as usize] = [2, 0];
    assert!(!line.is_full(Pool::Merge));
    line.counts[Repair as usize] = [1, 0];
    let yields = [false, false, false, true, false, true, false];
    assert_eq!(load.late(&line), yields);
    line.counts[Judge as usize] = [1, 0];
    assert!(load.late(&line)[Front as usize]);
    line.counts[Judge as usize] = [0, 0];
    line.rechecks = 0;
    line.counts[Merge as usize][1] = 1;
    assert_eq!(load.standing_ms(&line, Pool::Merge), 900);
    assert_eq!(load.standing_ms(&line, Pool::Checks), 60);
    assert_eq!(load.late(&line), yields);
    line.counts[Verify as usize] = [0, 1];
    line.counts[Prove as usize][0] = 8;
    assert_eq!(
        load.late(&line),
        [true, false, false, true, false, true, false]
    );
    for servers in 2..=WORKERS_MAX {
        line.servers[1] = servers;
        assert!(!line.is_full(Pool::Checks));
        assert_eq!(load.late(&line), yields);
    }
    assert_eq!(Load::default().late(&line), [false; SLOTS]);
}

fn crowded_wave() {
    use symbiote_core::schedule::{CheckResult::Crowded, CheckWindow};

    let mut window = CheckWindow::load([5, 1], 5);
    for _ in 0..4 {
        window.finish(5, Crowded, 5, u64::MAX);
        assert_eq!(window.save(), [3, 0]);
        window = CheckWindow::load(window.save(), 5);
    }
    window.finish(3, Crowded, 5, u64::MAX);
    assert_eq!(window.save(), [2, 0]);
    window.finish(5, Crowded, 5, u64::MAX);
    assert_eq!(window.save(), [2, 0], "late result raised the cap");
    window.finish(2, Crowded, 5, u64::MAX);
    assert_eq!(window.save(), [1, 0]);
}

fn check_pressure() {
    use symbiote_core::schedule::{CheckResult::*, CheckWindow};

    const GIB: u64 = 1024 * 1024 * 1024;
    let open = CheckWindow::load([0, 0], WORKERS_MAX);
    assert_eq!(open.slots(585 * GIB / 100), 3);
    assert_eq!(open.slots(38 * GIB / 10), 2);
    assert_eq!(open.slots(18 * GIB / 10), 1);
    for turns in 1..=WORKERS_MAX {
        let mut window = CheckWindow::load([0, 0], turns);
        let slots = |window: CheckWindow| window.slots(u64::MAX);
        assert_eq!(slots(window), turns);
        assert_eq!(window.slots(0), 1);
        assert_eq!(window.slots(GIB - 1), 1);
        assert_eq!(window.slots(GIB), 1);
        assert_eq!(window.slots(2 * GIB - 1), 1);
        assert_eq!(window.slots(2 * GIB), turns.min(2));
        for _ in 0..turns {
            let before = slots(window);
            window.finish(before, Crowded, turns, u64::MAX);
            assert_eq!(slots(window), before.div_ceil(2));
        }
        assert_eq!(slots(window), 1);
        for cap in 1..turns {
            for _ in 1..4 * cap {
                window.finish(cap, Completed, turns, u64::MAX);
            }
            window.finish(turns, Completed, turns, u64::MAX);
            assert_eq!(slots(window), cap, "counted an old completion");
            window.finish(cap, Interrupted, turns, u64::MAX);
            for _ in 1..4 * cap {
                window.finish(cap, Completed, turns, u64::MAX);
            }
            window.finish(cap, Completed, turns, 0);
            assert_eq!(slots(window), cap, "grew without headroom");
            for _ in 0..4 * cap {
                window = CheckWindow::load(window.save(), turns);
                assert_eq!(slots(window), cap, "grew before four clean rounds");
                window.finish(cap, Completed, turns, u64::MAX);
            }
            assert_eq!(slots(window), cap + 1);
        }
    }
}

fn batch_limits() {
    let mut batch = Batch::default();
    assert!(!batch.has_room(0));
    let hunts = |width, elsewhere| batch.hunts(places(width, elsewhere));
    assert_eq!(hunts(1, 0), Hunts::Follow, "a hunt waits for nobody");
    assert_eq!(hunts(2, 1), Hunts::Wait, "a hunt took the last place");
    assert_eq!(hunts(3, 1), Hunts::Lead, "one of three places hunts");
    for pending in 1..=WORKERS_MAX {
        assert!(batch.has_room(pending));
        batch.start();
        assert_eq!(batch.active(), pending);
        assert!(!batch.has_room(pending));
    }
    for run in [1, 2] {
        batch.finish(run, Some(Outcome::Interrupted));
    }
    batch.finish(3, Some(Outcome::Ready));
    assert!(!batch.draining());
    for _ in 0..3 {
        batch.finish(4, Some(Outcome::Interrupted));
    }
    assert!(!batch.draining(), "one run stopped the others");
    for run in [5, 6] {
        batch.finish(run, Some(Outcome::Interrupted));
    }
    assert!(batch.draining());
    assert!(!batch.has_room(WORKERS_MAX));
    batch.finish(7, Some(Outcome::NoFinding));
    assert!(batch.has_room(WORKERS_MAX), "waited for the slowest step");
    while batch.active() > 0 {
        batch.finish(7, Some(Outcome::NoFinding));
    }
    assert_eq!(batch.completion(), Some(Completion::Ready));

    let mut steps = Batch::default();
    for ended in [Some(Outcome::Interrupted), None].repeat(3) {
        steps.start();
        steps.finish(1, ended);
    }
    assert!(!steps.draining(), "a finished step counts for nothing");
    assert_eq!(steps.completion(), Some(Completion::Interrupted));

    let mut single = Batch::new(true);
    for ended in [None, Some(Outcome::Ready)] {
        single.start();
        assert!(!single.has_room(WORKERS_MAX));
        let hunts = single.hunts(places(1, 1));
        assert_eq!(hunts, Hunts::Follow, "a single round waits for others");
        single.finish(1, ended);
    }
    assert!(!single.has_room(1), "began a second case");
    assert_eq!(single.completion(), Some(Completion::Ready));
    assert_eq!(Batch::new(true).completion(), None);
}

fn retry_delays() {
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
    assert_eq!(after_batch(None, 60), ("idle", None));
}

fn places(width: usize, elsewhere: usize) -> Places {
    Places {
        width,
        share: width,
        elsewhere,
        hunting: 0,
        asking: 0,
        turn: None,
    }
}

fn bottleneck() {
    use Action::{Judge, Repair, Review, Verify};
    use symbiote_core::schedule::Demand::{Collecting, Ready};
    let batch = Batch::default();
    let mut now = Places {
        asking: 2,
        hunting: 1,
        ..places(4, 0)
    };
    let waiting = [0, 1, 2, 3, 2, 1, 0];
    let fixed = waiting.map(|_| batch.hunts(now) == Hunts::Lead);
    let liquid = waiting.map(|count| {
        let reviews = std::iter::repeat_n(Ready(Review), count);
        batch.dispatch(now).leads(reviews)
    });
    assert_eq!(fixed, [false; 7]);
    assert_eq!(liquid, [true, true, false, false, false, true, true]);
    let lead = |now, work: &[Action]| batch.dispatch(now).leads(work.iter().copied().map(Ready));
    assert!(lead(now, &[Verify, Verify, Review]));
    let collecting = std::iter::repeat_n(Collecting, LISTED_MAX);
    assert!(batch.dispatch(now).leads(collecting));
    assert!(!lead(now, &[Repair; LISTED_MAX]));
    assert!(!lead(now, &[Judge, Review]));
    now.width = 3;
    now.share = 3;
    assert!(!lead(now, &[Review]));
    assert!(lead(now, &[Verify]));
    now.width = 0;
    now.share = 0;
    assert!(!lead(now, &[Review]));
    now.width = 4;
    now.share = 4;
    assert!(lead(now, &[Review]));
    now.hunting = 0;
    now.turn = ordinary_turn(3);
    assert!(lead(now, &[Review; WORKERS_MAX]));
    now.turn = ordinary_turn(7);
    assert!(!lead(now, &[Review; WORKERS_MAX]));
}

fn review_backlog(adaptive: bool) -> [usize; 8] {
    use symbiote_core::schedule::Demand;
    let batch = Batch::default();
    let mut now = Places {
        asking: 2,
        ..places(3, 0)
    };
    let arrivals = [0, 2, 2, 0, 0, 0, 0, 0];
    let mut backlog = [0; 8];
    let mut waiting = 0;
    for (start, added) in arrivals.into_iter().enumerate() {
        waiting += added;
        now.turn = ordinary_turn(start as u64);
        let policy = if adaptive {
            batch.dispatch(now)
        } else {
            batch.hunts(now)
        };
        let ready = std::iter::repeat_n(Demand::Ready(Action::Review), waiting);
        let reviews = waiting > 0 && !policy.leads(ready);
        waiting -= usize::from(reviews);
        backlog[start] = waiting;
    }
    assert_eq!(now.asking + 1, now.width);
    assert_eq!(now.hunting, 0);
    backlog
}

fn hunting_share() {
    let stages = [Action::Hunt, Action::Prove, Action::Judge, Action::Repair].map(Action::stage);
    let border = [Stage::Find, Stage::Find, Stage::Find, Stage::Fix];
    assert_eq!(stages, border, "judging waits with the repairs");
    let turns = [3, 7, 11, 15].map(ordinary_turn);
    let both = [Some(Stage::Find), Some(Stage::Fix)];
    assert_eq!(turns.as_slice(), both.repeat(2), "one kind gets every turn");
    let open = (0..40).filter(|starts| ordinary_turn(*starts).is_none());
    assert_eq!(open.count(), 30, "the fast track never rests");
    for (width, share, elsewhere, kept) in [
        (0, 0, 0, 0),
        (1, 1, 0, 0),
        (2, 2, 0, 0),
        (3, 3, 0, 1),
        (8, 8, 0, 3),
        (32, 32, 0, 12),
        (32, 32, 20, 12),
        (32, 32, 40, 12),
        (32, 8, 0, 3),
    ] {
        let mut batch = Batch::default();
        let mut now = Places {
            share,
            ..places(width, elsewhere)
        };
        assert!(!now.is_over_share(), "over before the first step");
        while batch.has_room(width) {
            let is_hunt = batch.hunts(now) == Hunts::Lead;
            now.hunting += usize::from(is_hunt);
            now.asking += 1;
            batch.start();
        }
        let told = format!("{share} of {width}, {elsewhere} elsewhere");
        assert_eq!(now.is_over_share(), width > 0, "{told}");
        assert_eq!(now.hunting, kept, "{told}");
        assert_ne!(batch.hunts(now), Hunts::Lead, "{told}");
        now.turn = Some(Stage::Find);
        now.hunting = 0;
        assert_eq!(batch.hunts(now), Hunts::Lead, "never a hunt: {told}");
        (now.turn, now.hunting) = (None, kept);
        if kept > 0 {
            now.hunting -= 1;
            assert_eq!(batch.hunts(now), Hunts::Lead, "lost a place: {told}");
            now.turn = Some(Stage::Fix);
            assert_eq!(batch.hunts(now), Hunts::Follow, "fixes never lead: {told}");
        }
    }
}

pub(super) fn delivery() {
    use symbiote_core::schedule::{DELIVERY_WAIT_SECS, delay};
    assert_eq!(delay(90, false), 90);
    assert_eq!(delay(90, true), DELIVERY_WAIT_SECS);
    assert_eq!(delay(3, true), 3);
    assert_eq!(delay(0, true), 0);
}

fn delivery_retry() {
    use symbiote_core::schedule::{REMOTE_WAKE_SECS, sync_due};
    assert!(sync_due(false, None) && sync_due(false, Some(REMOTE_WAKE_SECS)));
    assert!(!sync_due(false, Some(REMOTE_WAKE_SECS - 1)));
    assert!(!sync_due(true, None), "a delivery syncs by itself");
}

fn cut_offs() {
    use CutOff::{Failed, Killed, Paused, Stopped, Unfit};
    let now = 5_000;
    let once = |left: Unfinished, by: &CutOff| left.cut_off(*by);
    for (cuts, cut_offs, after_ms) in [
        (&[Failed(now)][..], 1, now + 60_000),
        (&[Failed(now); 2], 2, now + 600_000),
        (&[Failed(now); 3], 3, now),
        (&[Failed(now), Killed], 2, 0),
        (&[Killed; 2], 2, 0),
        (&[Killed; 4], 3, 0),
        (&[Paused(now); 9], 0, now + 60_000),
        (&[Stopped; 9], 0, 0),
        (&[Failed(1), Paused(now), Stopped], 1, 0),
        (&[Failed(1), Failed(1), Paused(now)], 2, now + 600_000),
        (&[Unfit], 3, 0),
        (&[Killed, Unfit], 3, 0),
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
        assert_eq!(left.tried(Some(Killed), true), left, "an idle try counts");
        assert_eq!(left.tried(None, false), first);
        assert_eq!(first.tried(Some(cuts[0]), false), once(first, &cuts[0]));
    }
}

pub(super) fn piles() {
    let row = |run, target: &str, rule, harm| Collected {
        bug: run,
        run,
        scope: "one".into(),
        target: target.into(),
        rule,
        harm,
        rest_until_ms: None,
        since_ms: run,
        is_urgent: harm == Severity::Critical,
        is_asked: false,
        supplied: None,
    };
    let rows = [
        row(1, "a/one.ts", Some(7), Severity::Low),
        row(2, "a/one.ts", None, Severity::Medium),
        row(3, "a/one.ts", Some(8), Severity::High),
        row(4, "a/two.ts", Some(7), Severity::High),
        row(5, "b/two.ts", Some(7), Severity::High),
        row(6, "a/one.ts", Some(7), Severity::Critical),
        row(7, "c/one.ts", None, Severity::Low),
        row(8, "c/two.ts", None, Severity::Low),
        row(9, "a/three.ts", Some(7), Severity::Medium),
    ];
    for (first, due) in [
        (1, vec![1, 3, 2, 4, 5, 9]),
        (2, vec![2, 3, 1, 4, 9]),
        (3, vec![3, 2, 1, 4, 9]),
        (4, vec![4, 5, 9, 1, 3, 2]),
        (5, vec![5, 4, 9, 1]),
        (6, vec![6]),
        (7, vec![7, 8]),
        (10, vec![10]),
    ] {
        assert_eq!(chunk(&rows, first), due, "the list of {first}");
        assert!(due.len() <= LISTED_MAX);
    }
    let mut apart = rows.to_vec();
    apart[1].scope = "two".into();
    assert_eq!(chunk(&apart, 1), [1, 3, 4, 5, 9], "piled across branches");
    let mut many = rows.to_vec();
    many.extend((10..=15).map(|id| row(id, "a/four.ts", None, Severity::Low)));
    assert_eq!(chunk(&many, 1), [1, 3, 2, 4, 5, 9, 10, 11]);
    assert_eq!(Left::of(&many, &chunk(&many, 1), 15).why, Why::Full);
    many.push(row(16, "a/two.ts", None, Severity::Low));
    assert_eq!(chunk(&many, 1), [1, 3, 2, 4, 5, 9, 16, 10]);
    deadlines(&rows);
    isolated(&rows);
}

fn deadlines(rows: &[Collected]) {
    let minutes = |count: u64| count * 60_000;
    for (first, now_ms, due) in [
        (1, 9, Why::Early),
        (4, 9, Why::Early),
        (6, 9, Why::Urgent),
        (7, 6 + minutes(60), Why::Early),
        (7, 7 + minutes(60), Why::Due),
    ] {
        let found = Left::of(rows, &chunk(rows, first), now_ms);
        assert_eq!(found.why, due, "{first} at {now_ms}");
    }
    let mut two = [rows[3].clone(), rows[8].clone()];
    for (now_ms, due) in [(minutes(30), Why::Early), (4 + minutes(30), Why::Due)] {
        let found = Left::of(&two, &[9, 4], now_ms);
        assert_eq!(found.why, due, "two bugs, two waits");
        assert_eq!(found.waited, [(4, now_ms - 4), (9, now_ms - 9)]);
    }
    let deadline = two[1].since_ms + minutes(60);
    two[0].since_ms = deadline - minutes(1);
    assert_eq!(Left::of(&two, &[4, 9], deadline - 1).why, Why::Early);
    assert_eq!(Left::of(&two, &[4, 9], deadline).why, Why::Due);
    two[1].is_asked = true;
    assert_eq!(Left::of(&two, &[9, 4], deadline - 1).why, Why::Asked);
}

fn isolated(rows: &[Collected]) {
    let after = 61 * 60_000;
    assert_eq!(Left::of(rows, &[3], after).why, Why::Early);
    assert_eq!(Left::of(rows, &[2], after).why, Why::Early);
    assert_eq!(Left::of(rows, &[2, 6], after).why, Why::Early);
    let mut advisory = rows[1].clone();
    advisory.is_urgent = true;
    assert_eq!(Left::of(&[advisory], &[2], 3).why, Why::Urgent);
}

fn delayed_peaks() {
    use symbiote_core::schedule::CheckWindow;

    const MIB: u64 = 1024 * 1024;
    let window = CheckWindow::load([0, 0], 8);
    let limit = 5995 * MIB;
    assert_eq!(window.reserved(0, 0), 1);
    assert_eq!(window.reserved(limit, limit), 1);
    assert_eq!(window.reserved(8704 * MIB - 1, 8704 * MIB - 1), 1);
    assert_eq!(window.reserved(8704 * MIB, 8704 * MIB), 2);
    for delay in [0, 1, 41, 43, 99] {
        let old = pressure_run(window, limit, delay, false);
        let guarded = pressure_run(window, limit, delay, true);
        assert!(old > limit);
        assert_eq!(guarded, 3800 * MIB);
        assert_eq!(pressure_run(window, 9000 * MIB, delay, true), old);
    }
}

fn pressure_run(
    window: symbiote_core::schedule::CheckWindow,
    limit: u64,
    delay: usize,
    reserve: bool,
) -> u64 {
    const MIB: u64 = 1024 * 1024;
    const LIFE: usize = 240;
    let mut started = [None; 2];
    let mut peak = 0;
    for tick in 0..2 * LIFE {
        let mut busy = 0;
        let mut used = 0;
        for start in started.iter_mut().take(1 + usize::from(tick >= delay)) {
            let free = limit.saturating_sub(used);
            let slots = if reserve {
                window.reserved(free, limit)
            } else {
                window.slots(free)
            };
            if start.is_none() && busy < slots {
                *start = Some(tick);
            }
            if let Some(at) = *start
                && tick - at < LIFE
            {
                busy += 1;
                used += if tick - at < 120 { 512 } else { 3800 } * MIB;
            }
        }
        peak = peak.max(used);
    }
    assert!(started.iter().all(Option::is_some));
    assert!(started[1].is_some_and(|at| at <= LIFE));
    peak
}
