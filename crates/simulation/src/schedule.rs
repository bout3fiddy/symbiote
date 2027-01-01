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
    recheck_fill();
    room_tables();
    probe_ramp();
    no_waiter_runaway();
    legacy_place();
    waiter_barrier();
    small_and_huge_room();
    spares_grid();
    random_queues();
    drain_slots();
    drained_line();
    fair_checks();
    queue_pressure();
    predicted_visits();
    retry_delays();
}

fn recheck_turns() {
    use symbiote_core::schedule::{CheckTurns, Slot};

    for slots in 1..=8 {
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
            let (stage, nth) = turns.turn();
            options.check_turn(nth, stage);
            let recheck = turns.allows(slots, true);
            assert!(!last || !recheck);
            if slots == 1 {
                assert_eq!(recheck, run % 2 == 1);
            }
            let slot = if recheck {
                Slot::Merge
            } else {
                let action = match options.hunts {
                    Hunts::Follow => Action::Verify,
                    Hunts::Lead => Action::Prove,
                    Hunts::Wait | Hunts::Balance(_) => unreachable!(),
                };
                assert_eq!(
                    action,
                    [Action::Verify, Action::Prove][ordinary as usize % 2]
                );
                assert_eq!(options.turn.is_some(), (ordinary / 2) % 4 == 3);
                ordinary += 1;
                if action == Action::Prove {
                    Slot::Prove
                } else {
                    Slot::Verify
                }
            };
            turns.start(run, slot, [1, 1], false);
            running.push_back((run, recheck));
            let active: std::collections::BTreeSet<u64> = running
                .iter()
                .filter(|(_, checking)| *checking)
                .map(|(id, _)| *id)
                .collect();
            assert_eq!(turns.active(), &active);
            assert!(active.len() <= CheckTurns::share(slots));
            assert_eq!(
                turns.allows(slots, false),
                active.len() < CheckTurns::share(slots)
            );
            last = recheck;
        }
        assert!((16..32).contains(&ordinary));
        for (run, _) in running {
            turns.finish(run);
        }
        assert!(turns.active().is_empty());
    }
}

fn recheck_fill() {
    use symbiote_core::schedule::{CheckTurns, Slot};

    let shares = [1, 1, 1, 1, 2, 2, 3, 3, 4];
    let limits = [1, 1, 1, 2, 3, 4, 5, 6, 7];
    let mut options = crate::fixture::hunting(0);
    options.can_ask = false;
    for slots in 0..=8 {
        assert_eq!(CheckTurns::share(slots), shares[slots]);
        let mut turns = CheckTurns::default();
        for run in 1..=limits[slots] as u64 {
            let (stage, nth) = turns.turn();
            options.check_turn(nth, stage);
            assert!(!options.can_ask && options.checks == Some(true));
            assert_eq!(turns.allows(slots, false), (run as usize) <= shares[slots]);
            assert!(turns.may_fill(slots));
            turns.start(run, Slot::Merge, [1, 1], false);
            assert_eq!(turns.turn(), (Stage::Fix, 0));
            assert!(!turns.allows(slots, true));
        }
        assert!(!turns.allows(slots, false));
        assert!(!turns.may_fill(slots));
        turns.finish(1);
        assert!(turns.may_fill(slots));
        assert!(!turns.allows(slots, true));
        for run in 2..=limits[slots] as u64 {
            turns.finish(run);
        }
        assert!(turns.active().is_empty());
    }
    let mut turns = CheckTurns::default();
    for run in 1..=4 {
        assert!(turns.allows(8, false));
        turns.start(run, Slot::Merge, [1, 1], false);
    }
    assert!(!turns.allows(8, false) && turns.may_fill(8));
    for run in 1..=3 {
        assert!(!turns.allows(1, false) && !turns.allows(1, true));
        assert!(!turns.may_fill(1));
        turns.finish(run);
    }
    assert!(!turns.allows(1, false) && !turns.may_fill(1));
    turns.finish(4);
    assert!(turns.allows(1, false) && turns.may_fill(1));
    assert!(!turns.allows(1, true));
    turns.start(5, Slot::Verify, [1, 1], false);
    assert!(turns.allows(1, true) && turns.turn() == (Stage::Find, 0));
    turns.start(6, Slot::Prove, [1, 1], false);
    assert_eq!(turns.turn(), (Stage::Fix, 1));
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
    let both = [true, false, false, true, false, false, false];
    assert_eq!(
        load.late(&line),
        [true, false, false, false, false, false, false]
    );
    line.counts[Judge as usize] = [1, 0];
    assert!(load.late(&line)[Front as usize]);
    line.counts[Judge as usize] = [0, 0];
    line.rechecks = 0;
    line.counts[Merge as usize][1] = 1;
    assert_eq!(load.standing_ms(&line, Pool::Merge), 900);
    assert_eq!(load.standing_ms(&line, Pool::Checks), 60);
    assert_eq!(load.late(&line), [false; SLOTS]);
    line.counts[Verify as usize] = [0, 1];
    line.counts[Prove as usize][0] = 8;
    assert_eq!(load.late(&line), both);
    for servers in 2..=WORKERS_MAX {
        line.servers[1] = servers;
        assert!(!line.is_full(Pool::Checks));
        assert_eq!(load.late(&line), [false; SLOTS]);
    }
    line.servers[1] = 1;
    line.counts[Review as usize] = [3, 0];
    assert_eq!(load.late(&line), both);
    assert_eq!(Load::default().late(&line), [false; SLOTS]);
}

fn crowded_wave() {
    use symbiote_core::schedule::{CheckResult::Crowded, CheckWindow};

    let mut window = CheckWindow::load([5, 1], 5);
    for _ in 0..4 {
        window.finish(5, 5, Crowded, 5, true);
        assert_eq!(window.save(), [3, 0]);
        window = CheckWindow::load(window.save(), 5);
    }
    window.finish(3, 3, Crowded, 5, true);
    assert_eq!(window.save(), [2, 0]);
    window.finish(5, 5, Crowded, 5, true);
    assert_eq!(window.save(), [2, 0], "late result raised the cap");
    window.finish(2, 2, Crowded, 5, true);
    assert_eq!(window.save(), [1, 0]);
}

fn check_pressure() {
    use symbiote_core::schedule::{CheckResult::*, CheckWindow};

    for turns in 1..=WORKERS_MAX {
        let mut window = CheckWindow::load([0, 0], turns);
        assert_eq!(window.cap(), turns);
        for _ in 0..turns {
            let before = window.cap();
            window.finish(before, before, Crowded, turns, true);
            let expected = if before <= 2 { 1 } else { before.div_ceil(2) };
            assert_eq!(window.cap(), expected);
        }
        assert_eq!(window.cap(), 1);
        for cap in 1..turns {
            for _ in 1..4 * cap {
                window.finish(cap, cap, Completed, turns, true);
            }
            window.finish(turns, turns, Completed, turns, true);
            assert_eq!(window.cap(), cap, "counted an old completion");
            window.finish(cap, cap, Interrupted, turns, true);
            for _ in 1..4 * cap {
                window.finish(cap, cap, Completed, turns, true);
            }
            window.finish(cap, cap, Completed, turns, false);
            assert_eq!(window.cap(), cap, "grew without headroom");
            for _ in 0..4 * cap {
                window = CheckWindow::load(window.save(), turns);
                assert_eq!(window.cap(), cap, "grew before four clean rounds");
                window.finish(cap, cap, Completed, turns, true);
            }
            assert_eq!(window.cap(), cap + 1);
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
    for (now_ms, due, repair_due) in [
        (3 + minutes(5), Why::Early, 4 + minutes(5)),
        (4 + minutes(5), Why::Due, 0),
    ] {
        let pile = symbiote_core::pile::Pile::all(two.to_vec(), now_ms).remove(0);
        assert_eq!((pile.why, pile.repair_due_ms()), (due, repair_due));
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
    use symbiote_core::pile::Pile;
    let after = 61 * 60_000;
    assert_eq!(Left::of(rows, &[3], after).why, Why::Due);
    assert_eq!(Left::of(rows, &[2], after).why, Why::Early);
    assert_eq!(Left::of(rows, &[2, 6], after).why, Why::Early);
    let medium = Pile::all(vec![rows[1].clone()], after).remove(0);
    assert_eq!((medium.why, medium.repair_due_ms()), (Why::Early, u64::MAX));
    for asked in [false, true] {
        let mut high = rows[2].clone();
        high.is_asked = asked;
        for (age_ms, due, repair_due) in [
            (299_999, Why::Early, high.since_ms + 300_000),
            (300_000, Why::Due, 0),
            (300_001, Why::Due, 0),
        ] {
            let now_ms = high.since_ms + age_ms;
            let pile = Pile::all(vec![high.clone()], now_ms).remove(0);
            assert_eq!((pile.why, pile.repair_due_ms()), (due, repair_due));
            let found = Left::of(&[high.clone()], &[high.run], now_ms);
            assert_eq!(found.why, due);
            assert_eq!(found.waited, [(high.run, age_ms)]);
        }
    }
    let mut advisory = rows[1].clone();
    advisory.is_urgent = true;
    let urgent = Pile::all(vec![advisory.clone()], 3).remove(0);
    assert_eq!((urgent.why, urgent.repair_due_ms()), (Why::Urgent, 0));
    assert_eq!(Left::of(&[advisory], &[2], 3).why, Why::Urgent);
    for mut given in [rows[1].clone(), rows[2].clone()] {
        given.supplied = Some(11);
        let pile = Pile::all(vec![given], 10).remove(0);
        assert_eq!((pile.why, pile.repair_due_ms()), (Why::Early, 0));
    }
}

fn place(ticket: u64, mib: u64, is_running: bool) -> symbiote_core::schedule::CheckPlace {
    assert!(mib > 0);
    assert!(ticket > 0 || is_running);
    symbiote_core::schedule::CheckPlace {
        ticket,
        bytes: mib * 1024 * 1024,
        is_running,
    }
}

fn room_of(
    places: &[symbiote_core::schedule::CheckPlace],
    usable: u64,
    cap: usize,
) -> symbiote_core::schedule::CheckRoom<'_> {
    assert!(cap > 0);
    assert!(places.iter().all(|place| place.bytes > 0));
    symbiote_core::schedule::CheckRoom {
        places,
        usable,
        free: usable,
        cap,
    }
}

fn room_tables() {
    use symbiote_core::schedule::{CheckPlace, check_limit, check_need};

    const MIB: u64 = 1024 * 1024;
    let usable = 8256 * MIB;
    for (peak, need, limit, alone) in [
        (None, 4128 * MIB, 8256 * MIB, 2usize),
        (Some(549), 805 * MIB, 1610 * MIB, 8),
        (Some(1757), 2013 * MIB, 4026 * MIB, 4),
        (Some(3309), 3_903_455_232, 7_806_910_464, 2),
        (Some(4547), 5_363_859_456, 8256 * MIB, 1),
    ] {
        let got = check_need(peak.map(|m| m * MIB), usable);
        assert_eq!(got, need);
        assert_eq!(check_limit(got, usable), Some(limit));
        let running: Vec<_> = (1..=alone as u64)
            .map(|ticket| CheckPlace {
                ticket,
                bytes: need,
                is_running: true,
            })
            .collect();
        let next = CheckPlace {
            ticket: alone as u64 + 1,
            bytes: need,
            is_running: false,
        };
        assert!(room_of(&running[..alone - 1], usable, 8).admits(&next));
        assert!(!room_of(&running, usable, 8).admits(&next));
    }
    let named_3: Vec<_> = (1..=3).map(|t| place(t, 2304, true)).collect();
    assert!(room_of(&named_3, usable, 8).admits(&place(4, 1024, false)));
    assert!(room_of(&[place(1, 5376, true)], usable, 8).admits(&place(2, 2304, false)));
    let one_probe = [place(1, 5376, true), place(2, 1024, true)];
    assert!(room_of(&one_probe, usable, 8).admits(&place(3, 1024, false)));
    let two_probes = [
        place(1, 5376, true),
        place(2, 1024, true),
        place(3, 1024, true),
    ];
    assert!(!room_of(&two_probes, usable, 8).admits(&place(4, 1024, false)));
    whole_beside_named();
    slot_tables(usable);
}

fn whole_beside_named() {
    use symbiote_core::schedule::{CheckPlace, check_need};

    const MIB: u64 = 1024 * 1024;
    let usable = 8307 * MIB;
    let whole = check_need(Some(5294 * MIB), usable);
    let named = check_need(Some(1409 * MIB), usable);
    let busy = CheckPlace {
        ticket: 1,
        bytes: whole,
        is_running: true,
    };
    let next = CheckPlace {
        ticket: 2,
        bytes: named,
        is_running: false,
    };
    assert!(room_of(&[busy], usable, 8).admits(&next));
    assert_eq!(room_of(&[busy], usable, 8).slots(named), 2);
    let paired = [
        busy,
        CheckPlace {
            is_running: true,
            ..next
        },
    ];
    let second = CheckPlace { ticket: 3, ..next };
    assert!(!room_of(&paired, usable, 8).admits(&second));
    let heavy_whole = check_need(Some(5693 * MIB), usable);
    let heavy_named = check_need(Some(1946 * MIB), usable);
    let heavy = CheckPlace {
        ticket: 1,
        bytes: heavy_whole,
        is_running: true,
    };
    let heavy_next = CheckPlace {
        ticket: 2,
        bytes: heavy_named,
        is_running: false,
    };
    assert!(!room_of(&[heavy], usable, 8).admits(&heavy_next));
    assert_eq!(room_of(&[heavy], usable, 8).slots(heavy_named), 1);
}

fn slot_tables(usable: u64) {
    use symbiote_core::schedule::{CheckPlace, CheckRoom};

    const MIB: u64 = 1024 * 1024;
    let slots = |places: &[CheckPlace]| {
        CheckRoom {
            places,
            usable,
            free: usable,
            cap: 8,
        }
        .slots(2304 * MIB)
    };
    assert_eq!(slots(&[]), 3);
    let probes: Vec<_> = (1..=8).map(|t| place(t, 1024, true)).collect();
    assert_eq!(slots(&probes[..3]), 8);
    assert_eq!(slots(&probes), 8);
    assert_eq!(slots(&[place(1, 5376, true)]), 2);
    assert_eq!(slots(&[place(1, 5376, true), place(2, 5376, false)]), 2);
    let waiting_3 = [
        place(1, 5376, true),
        place(2, 5376, false),
        place(3, 5376, false),
        place(4, 5376, false),
    ];
    assert_eq!(slots(&waiting_3), 2);
}

fn probe_ramp() {
    const MIB: u64 = 1024 * 1024;
    let usable = 8256 * MIB;
    let mut places = Vec::new();
    assert_eq!(room_of(&places, usable, 8).slots(2304 * MIB), 3);
    for ticket in 1..=8u64 {
        let probe = place(ticket, 1024, false);
        assert!(room_of(&places, usable, 8).admits(&probe));
        places.push(place(ticket, 1024, true));
    }
    assert_eq!(room_of(&places, usable, 8).slots(2304 * MIB), 8);
    assert_eq!(room_of(&places[..3], usable, 8).slots(2304 * MIB), 8);
    assert!(!room_of(&places, usable, 8).admits(&place(9, 1024, false)));
}

fn no_waiter_runaway() {
    use symbiote_core::schedule::CheckRoom;

    const MIB: u64 = 1024 * 1024;
    let usable = 8256 * MIB;
    let mut places = vec![place(1, 5376, true)];
    for ticket in 2..=8u64 {
        let waiting = place(ticket, 5376, false);
        let room = CheckRoom {
            places: &places,
            usable,
            free: usable,
            cap: 8,
        };
        assert!(!room.admits(&waiting));
        places.push(waiting);
        let after = CheckRoom {
            places: &places,
            usable,
            free: usable,
            cap: 8,
        };
        assert_eq!(after.slots(2304 * MIB), 2);
    }
}

fn legacy_place() {
    use symbiote_core::schedule::{CheckPlace, CheckRoom, check_need};

    const MIB: u64 = 1024 * 1024;
    let usable = 8256 * MIB;
    let cold = check_need(None, usable);
    for bad in [&[][..], &[0; 17][..], &[1; 17][..]] {
        let mut raw = bad.to_vec();
        if raw.len() == 17 && raw[16] == 1 {
            raw[16] = 2;
        }
        let legacy = CheckPlace::load(&raw, usable);
        assert_eq!(
            legacy,
            CheckPlace {
                ticket: 0,
                bytes: cold,
                is_running: true,
            }
        );
    }
    let saved = place(7, 2304, false);
    assert_eq!(CheckPlace::load(&saved.save(), usable), saved);
    let legacy = CheckPlace::load(&[], usable);
    let room = CheckRoom {
        places: &[legacy],
        usable,
        free: usable,
        cap: 8,
    };
    assert!(room.admits(&place(1, 4128, false)));
    assert!(!room.admits(&place(1, 4129, false)));
    let one = CheckRoom {
        places: &[legacy],
        usable,
        free: usable,
        cap: 1,
    };
    assert!(!one.admits(&place(1, 1024, false)));
}

fn admit_ready(
    running: &mut Vec<(symbiote_core::schedule::CheckPlace, usize)>,
    waiting: &mut Vec<(symbiote_core::schedule::CheckPlace, usize)>,
    usable: u64,
    cap: usize,
    use_free: bool,
    probes: &std::collections::BTreeSet<u64>,
) -> Vec<u64> {
    use symbiote_core::schedule::CheckRoom;

    assert!(cap > 0);
    let mut started = Vec::new();
    let mut idx = 0;
    while idx < waiting.len() {
        let own = waiting[idx].0;
        let rest = waiting
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .map(|(_, (place, _))| *place);
        let others: Vec<_> = running
            .iter()
            .map(|(place, _)| *place)
            .chain(rest)
            .collect();
        let used: u64 = running.iter().map(|(place, _)| place.bytes).sum();
        let free = if use_free {
            usable.saturating_sub(used)
        } else {
            usable
        };
        let room = CheckRoom {
            places: &others,
            usable,
            free,
            cap,
        };
        let ok = room.admits(&own) || probes.contains(&own.ticket) && room.passes(&own);
        if ok {
            let (mut admitted, dur) = waiting.remove(idx);
            admitted.is_running = true;
            started.push(admitted.ticket);
            running.push((admitted, dur));
        } else {
            idx += 1;
        }
    }
    assert!(running.len() <= cap);
    started
}

fn waiter_barrier() {
    use std::collections::BTreeSet;

    const MIB: u64 = 1024 * 1024;
    let usable = 8256 * MIB;
    let barrier = [place(1, 1024, true), place(2, 8256, false)];
    let probe = place(3, 1024, false);
    assert!(!room_of(&barrier, usable, 8).admits(&probe));
    assert!(room_of(&barrier, usable, 8).passes(&probe));
    let mut running = vec![
        (place(1, 1024, true), 3usize),
        (place(2, 1024, true), 3),
        (place(3, 1024, true), 3),
        (place(4, 1024, true), 3),
    ];
    let mut waiting = vec![(place(5, 5376, false), 5usize)];
    let mut whole_started = None;
    let none = BTreeSet::new();
    for (next_ticket, tick) in (6u64..).zip(0..20usize) {
        running.retain_mut(|(_, left)| {
            *left -= 1;
            *left > 0
        });
        waiting.push((place(next_ticket, 1024, false), 3));
        let started = admit_ready(&mut running, &mut waiting, usable, 8, false, &none);
        if started.contains(&5) {
            whole_started = Some(tick);
        }
    }
    assert!(whole_started.is_some_and(|tick| tick <= 4));
}

fn small_and_huge_room() {
    use symbiote_core::schedule::{
        CHECK_MARGIN_BYTES, CheckPlace, CheckRoom, check_limit, check_need, learned_peak,
    };

    const MIB: u64 = 1024 * 1024;
    for usable in [0u64, 1, 2164 * MIB] {
        let need = check_need(None, usable);
        assert_eq!(need, usable.max(1));
        let first = CheckPlace {
            ticket: 1,
            bytes: need,
            is_running: false,
        };
        let empty = CheckRoom {
            places: &[],
            usable,
            free: usable,
            cap: 8,
        };
        assert_eq!(empty.slots(need), 1);
        assert!(empty.admits(&first));
        let busy = CheckPlace {
            is_running: true,
            ..first
        };
        let one = CheckRoom {
            places: &[busy],
            usable,
            free: usable,
            cap: 8,
        };
        assert_eq!(one.slots(need), 1);
        assert!(!one.admits(&CheckPlace { ticket: 2, ..first }));
    }
    let huge = u64::MAX - CHECK_MARGIN_BYTES;
    let cold = check_need(None, huge);
    assert_eq!(cold, 4096 * MIB);
    assert_eq!(check_need(Some(u64::MAX), huge), huge);
    assert_eq!(check_limit(cold, huge), Some(8192 * MIB));
    assert_eq!(check_limit(huge, huge), None);
    assert_eq!(learned_peak(Some(u64::MAX), u64::MAX), u64::MAX);
    assert!(learned_peak(Some(u64::MAX), 0) < u64::MAX);
    let many: Vec<_> = (1..=8u64)
        .map(|ticket| CheckPlace {
            ticket,
            bytes: cold,
            is_running: true,
        })
        .collect();
    let huge_room = CheckRoom {
        places: &many,
        usable: huge,
        free: huge,
        cap: 8,
    };
    assert_eq!(huge_room.slots(cold), 8);
    assert!(!huge_room.admits(&CheckPlace {
        ticket: 9,
        bytes: cold,
        is_running: false,
    }));
}

fn random_queues() {
    use symbiote_core::schedule::CheckPlace;

    const MIB: u64 = 1024 * 1024;
    let usable = 8256 * MIB;
    let sizes = [1024u64, 2304, 4096, 5376, 8256];
    let mut state = 42u64;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    for cap in [2usize, 4, 8] {
        let mut waiting: Vec<(CheckPlace, usize)> = (1..=48u64)
            .map(|ticket| {
                let mib = sizes[(next() as usize) % sizes.len()];
                let dur = 1 + (next() as usize) % 5;
                (place(ticket, mib, false), dur)
            })
            .collect();
        let mut running: Vec<(CheckPlace, usize)> = Vec::new();
        let mut done = 0usize;
        let none = std::collections::BTreeSet::new();
        for _ in 0..400 {
            running.retain_mut(|(_, left)| {
                *left -= 1;
                done += usize::from(*left == 0);
                *left > 0
            });
            admit_ready(&mut running, &mut waiting, usable, cap, true, &none);
            let total: u128 = running.iter().map(|(p, _)| u128::from(p.bytes)).sum();
            assert!(running.len() <= cap && total <= u128::from(usable));
            assert!(waiting.is_empty() || !running.is_empty());
            if waiting.is_empty() && running.is_empty() {
                break;
            }
        }
        assert_eq!(done, 48);
    }
}

fn drain_slots() {
    use symbiote_core::schedule::{CheckPlace, CheckRoom, Load, Queues, SLOTS, Slot::*};

    const MIB: u64 = 1024 * 1024;
    let usable = 8307 * MIB;
    let cap_of = |places: &[CheckPlace], cap| {
        let s = room_of(places, usable, cap).capacity(1812 * MIB, 757 * MIB);
        (s.any, s.steady, s.short)
    };
    assert_eq!(cap_of(&[], 8), (4, 4, 8));
    assert_eq!(
        cap_of(&[place(1, 1812, true), place(2, 8307, false)], 8),
        (1, 4, 8)
    );
    assert_eq!(
        cap_of(&[place(1, 5789, true), place(2, 8307, false)], 8),
        (1, 2, 5)
    );
    assert_eq!(
        cap_of(&[place(2, 8307, false), place(3, 757, true)], 8),
        (1, 1, 2)
    );
    assert_eq!(cap_of(&[place(2, 8307, true)], 8), (1, 1, 1));
    let zero = CheckRoom {
        places: &[],
        usable: 0,
        free: 0,
        cap: 8,
    }
    .capacity(1, 1);
    assert_eq!((zero.any, zero.steady, zero.short), (1, 1, 1));
    let five: Vec<_> = (1..=5).map(|t| place(t, 757, true)).collect();
    assert_eq!(cap_of(&five, 2), (2, 2, 2));
    assert!(!room_of(&five, usable, 2).passes(&place(6, 757, false)));
    let load = Load::of(&[(0, 0, 50_000, 1), (1, 1, 9_000, 1), (4, 1, 132_000, 1)]);
    assert_eq!(load.costs(), [9_000, 132_000]);
    let mut line = Queues {
        counts: [[0; 2]; SLOTS],
        rechecks: 0,
        servers: [4, 1, 1],
    };
    line.counts[Prove as usize] = [11, 0];
    line.counts[Verify as usize] = [0, 2];
    assert!(load.late(&line)[Front as usize]);
    line.servers[1] = 4;
    assert!(!load.late(&line)[Front as usize]);
}

fn drained_line() {
    use std::collections::BTreeSet;

    const MIB: u64 = 1024 * 1024;
    let usable = 8307 * MIB;
    let mut running = vec![(place(1, 1812, true), 10usize)];
    let mut waiting = vec![
        (place(2, 8307, false), 4usize),
        (place(3, 5789, false), 4usize),
    ];
    let mut probes = BTreeSet::new();
    let (mut passed_both, mut ended_1) = (false, None);
    let (mut started_2, mut ended_2, mut started_3) = (None, None, None);
    for (next_ticket, tick) in (4u64..).zip(0..30usize) {
        running.retain_mut(|(p, left)| {
            *left -= 1;
            if *left == 0 {
                if p.ticket == 1 {
                    ended_1 = Some(tick);
                } else if p.ticket == 2 {
                    ended_2 = Some(tick);
                }
            }
            *left > 0
        });
        probes.insert(next_ticket);
        waiting.push((place(next_ticket, 757, false), 3));
        let started = admit_ready(&mut running, &mut waiting, usable, 8, true, &probes);
        if started.contains(&2) {
            started_2 = Some(tick);
        }
        if started.contains(&3) {
            assert!(started_2.is_some());
            started_3 = Some(tick);
        }
        if started_2.is_none() && started_3.is_none() && started.iter().any(|t| *t >= 4) {
            passed_both = true;
        }
        if running.iter().any(|(p, _)| p.ticket == 2) {
            assert_eq!(running.len(), 1);
        }
        let total: u128 = running.iter().map(|(p, _)| u128::from(p.bytes)).sum();
        assert!(running.len() <= 8 && total <= u128::from(usable));
    }
    assert!(passed_both);
    let end1 = ended_1.expect("#1 ended");
    let start2 = started_2.expect("#2 started");
    assert!(start2 <= end1 + 3);
    assert_eq!(ended_2, Some(start2 + 4));
    assert!(started_3.is_some());
    free_only_pass();
}

fn free_only_pass() {
    use symbiote_core::schedule::{CheckPlace, CheckRoom};

    let free_only = [
        CheckPlace {
            ticket: 1,
            bytes: 6,
            is_running: false,
        },
        CheckPlace {
            ticket: 2,
            bytes: 2,
            is_running: true,
        },
    ];
    let room = CheckRoom {
        places: &free_only,
        usable: 10,
        free: 4,
        cap: 3,
    };
    let probe = CheckPlace {
        ticket: 3,
        bytes: 2,
        is_running: false,
    };
    assert!(!room.passes(&probe));
}

fn fair_checks() {
    use symbiote_core::schedule::{CheckTurns, Slot};

    let costs = [9_000u64, 132_000];
    let mut turns = CheckTurns::default();
    let (mut proves, mut verifies) = (10usize, 5usize);
    let (mut now, mut run, mut first, mut last_prove) = (0u64, 1u64, None, 0u64);
    let mut active: Vec<(u64, u64)> = Vec::new();
    while proves > 0 || verifies > 0 {
        while active.len() < 3 && (proves > 0 || verifies > 0) {
            let want_prove = turns.turn().0 == Stage::Find;
            let pick_prove = want_prove && proves > 0 || verifies == 0;
            let (slot, dur) = if pick_prove {
                proves -= 1;
                last_prove = now;
                (Slot::Prove, costs[0])
            } else {
                verifies -= 1;
                (Slot::Verify, costs[1])
            };
            first.get_or_insert(slot);
            turns.start(run, slot, costs, false);
            active.push((now + dur, run));
            run += 1;
        }
        active.sort();
        now = active[0].0;
        let done: Vec<u64> = active
            .iter()
            .filter(|(end, _)| *end == now)
            .map(|(_, id)| *id)
            .collect();
        active.retain(|(end, _)| *end > now);
        for id in done {
            turns.finish(id);
        }
    }
    assert_eq!(first, Some(Slot::Verify));
    assert_eq!(last_prove, 36_000);
    fair_balance(costs);
    fair_lane(costs);
    fair_starve();
}

fn fair_balance(costs: [u64; 2]) {
    use symbiote_core::schedule::{CheckTurns, Slot};

    let mut endless = CheckTurns::default();
    let (mut between, mut gap) = (Vec::new(), 0usize);
    for id in 1..=100u64 {
        if endless.turn().0 == Stage::Fix {
            if id > 1 {
                between.push(gap);
                gap = 0;
            }
            endless.start(id, Slot::Verify, costs, false);
            if between.len() == 3 {
                break;
            }
        } else {
            gap += 1;
            endless.start(id, Slot::Prove, costs, false);
        }
    }
    assert_eq!(between, [15, 15, 14]);
    let mut clamp = CheckTurns::default();
    clamp.start(1, Slot::Verify, costs, false);
    clamp.start(2, Slot::Merge, [1, 1], false);
    assert_eq!(clamp.turn(), (Stage::Find, 0));
    clamp.start(3, Slot::Prove, [1, 1], false);
    assert_eq!(clamp.turn(), (Stage::Fix, 1));
    let mut equal = CheckTurns::default();
    equal.start(1, Slot::Prove, [1, 1], false);
    assert_eq!(equal.turn().0, Stage::Fix);
    equal.start(2, Slot::Verify, [1, 1], false);
    assert_eq!(equal.turn().0, Stage::Fix);
    equal.start(3, Slot::Verify, [1, 1], false);
    assert_eq!(equal.turn().0, Stage::Find);
    let mut urgent = CheckTurns::default();
    urgent.start(1, Slot::Verify, costs, false);
    assert_eq!(urgent.turn().0, Stage::Find);
    urgent.start(2, Slot::Verify, costs, false);
    let mut urgent_proves = 0usize;
    for id in 3..=30u64 {
        if urgent.turn().0 == Stage::Fix {
            break;
        }
        urgent_proves += 1;
        urgent.start(id, Slot::Prove, costs, false);
    }
    assert_eq!(urgent_proves, 15);
}

fn fair_lane(costs: [u64; 2]) {
    use symbiote_core::schedule::{CheckTurns, Slot};

    let mut turns = CheckTurns::default();
    let mut active: Vec<(usize, u64)> = (1..=5).map(|t| (t, t as u64)).collect();
    let (mut next_id, mut streak, mut max_streak) = (10u64, 0usize, 0usize);
    let (mut verifies, mut rechecks) = (0usize, 0usize);
    for tick in 0..100usize {
        active.sort();
        let done: Vec<u64> = active
            .iter()
            .filter(|(end, _)| *end == tick)
            .map(|(_, id)| *id)
            .collect();
        active.retain(|(end, _)| *end > tick);
        for id in done {
            turns.finish(id);
        }
        while active.len() < 4 || active.len() < 8 && turns.lends(8) {
            let lent = active.len() >= 4;
            let slot = if lent {
                streak += 1;
                max_streak = max_streak.max(streak);
                Slot::Prove
            } else {
                streak = 0;
                if turns.allows(4, true) {
                    rechecks += 1;
                    Slot::Merge
                } else if turns.turn().0 == Stage::Find {
                    Slot::Prove
                } else {
                    verifies += 1;
                    Slot::Verify
                }
            };
            turns.start(next_id, slot, costs, lent);
            active.push((tick + 5, next_id));
            next_id += 1;
        }
    }
    assert!(max_streak <= 8);
    assert!(verifies >= 3 && rechecks >= 3);
}

fn fair_starve() {
    use symbiote_core::schedule::{CheckTurns, Slot};

    let mut starve = CheckTurns::default();
    let mut id = 1u64;
    let mut admitted_verifies = 0usize;
    for _ in 0..10 {
        assert_eq!(starve.turn().0, Stage::Fix);
        assert!(starve.allows(1, true));
        let r = id;
        id += 1;
        starve.start(r, Slot::Merge, [1, 1], false);
        assert!(starve.lends(2));
        let p1 = id;
        id += 1;
        starve.start(p1, Slot::Prove, [1, 1], true);
        starve.finish(r);
        assert!(starve.lends(2));
        let p2 = id;
        id += 1;
        starve.start(p2, Slot::Prove, [1, 1], true);
        starve.finish(p1);
        starve.finish(p2);
        assert!(!starve.allows(1, true));
        assert_eq!(starve.turn().0, Stage::Fix);
        let v = id;
        id += 1;
        starve.start(v, Slot::Verify, [1, 1], false);
        starve.finish(v);
        let p3 = id;
        id += 1;
        starve.start(p3, Slot::Prove, [1, 1], false);
        starve.finish(p3);
        admitted_verifies += 1;
    }
    assert_eq!(admitted_verifies, 10);
}

fn spares_grid() {
    use symbiote_core::schedule::{CHECK_MARGIN_BYTES, CheckPlace, CheckRoom};

    const MIB: u64 = 1024 * 1024;
    let usable = 8192 * MIB;
    for cap in 1..=8usize {
        for running in 0..=cap {
            for waiters in 0..=3usize {
                let mut places = Vec::with_capacity(running + waiters);
                for ticket in 1..=running as u64 {
                    places.push(place(ticket, 1024, true));
                }
                for offset in 1..=waiters as u64 {
                    places.push(place(running as u64 + offset, 1024, false));
                }
                let held = running as u64 * 1024 * MIB;
                let zero = CheckRoom {
                    places: &places,
                    usable: 0,
                    free: usable,
                    cap,
                };
                assert!(!zero.spares(1, 1));
                let left = usable.saturating_sub(held);
                let probes = [
                    (usable, 1024 * MIB, 2048 * MIB),
                    (usable + 4096 * MIB, 1024 * MIB, 2048 * MIB),
                    (3072 * MIB, 1024 * MIB, 2048 * MIB),
                    (3072 * MIB - 1, 1024 * MIB, 2048 * MIB),
                    (usable, left.saturating_sub(2048 * MIB).max(1), 2048 * MIB),
                    (usable, left.saturating_sub(2048 * MIB) + 1, 2048 * MIB),
                ];
                for (free, bytes, typical) in probes {
                    let room = CheckRoom {
                        places: &places,
                        usable,
                        free,
                        cap,
                    };
                    let ok = room.spares(bytes, typical);
                    assert!(!(cap == 1 || waiters > 0) || !ok);
                    if ok {
                        let next = (running + waiters) as u64 + 1;
                        let mut after = places.clone();
                        after.push(CheckPlace {
                            ticket: next,
                            bytes,
                            is_running: true,
                        });
                        let room_after = CheckRoom {
                            places: &after,
                            usable,
                            free: free - bytes,
                            cap,
                        };
                        let normal = CheckPlace {
                            ticket: next + 1,
                            bytes: typical,
                            is_running: false,
                        };
                        assert!(room_after.admits(&normal));
                    }
                }
            }
        }
    }
    spares_overflow(CHECK_MARGIN_BYTES);
}

fn spares_overflow(margin: u64) {
    use symbiote_core::schedule::{CheckPlace, CheckRoom};

    let huge = u64::MAX - margin;
    let half = huge / 2;
    let room = CheckRoom {
        places: &[],
        usable: huge,
        free: u64::MAX,
        cap: 2,
    };
    assert!(room.spares(half, huge - half));
    assert!(!room.spares(half + 1, huge - half));
    assert!(!room.spares(u64::MAX, u64::MAX));
    let after = [CheckPlace {
        ticket: 1,
        bytes: half,
        is_running: true,
    }];
    let room_after = CheckRoom {
        places: &after,
        usable: huge,
        free: u64::MAX - half,
        cap: 2,
    };
    assert!(room_after.admits(&CheckPlace {
        ticket: 2,
        bytes: huge - half,
        is_running: false,
    }));
}
