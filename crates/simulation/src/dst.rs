use super::Stream;
use anyhow::{Result, ensure};
use symbiote_core::accept::{Gate, Next, Phase};
use symbiote_core::schedule::{
    CHECK_MARGIN_BYTES, CheckPlace, CheckResult, CheckRoom, CheckWindow, check_need,
};

const MIB: u64 = 1024 * 1024;
const WIDTH: usize = 8;
const LIFE: u64 = 240;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    None,
    ForgetReservation,
    CountWaveTwice,
    ForgetBackoff,
    IgnoreNewBase,
    SkipSpareRoom,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Failure {
    Overlap,
    Stalled,
    DoubleCut,
    LostLimit,
    StaleMerge,
    SpareCrowded,
}

struct Job {
    place: CheckPlace,
    start: Option<u64>,
}

impl Job {
    fn new(ticket: u64, usable: u64) -> Self {
        let bytes = check_need(None, usable);
        assert!(bytes > 0 && bytes <= usable);
        assert!(ticket > 0);
        Self {
            place: CheckPlace {
                ticket,
                bytes,
                is_running: false,
            },
            start: None,
        }
    }

    fn usage(&self, tick: u64) -> u64 {
        let Some(at) = self.start else { return 0 };
        assert!(at <= tick);
        let age = tick - at;
        assert!(age < 2 * LIFE);
        match age {
            0..120 => 512 * MIB,
            120..LIFE => 3800 * MIB,
            _ => 0,
        }
    }
}

fn pressure(limit: u64, delay: u64, restart: u64, change: Change) -> Result<u64, Failure> {
    let usable = limit - CHECK_MARGIN_BYTES;
    let mut jobs = [Job::new(1, usable), Job::new(2, usable)];
    let mut peak = 0;
    for tick in 0..2 * LIFE {
        if tick == restart {
            for job in &mut jobs {
                let saved = job.place.save();
                let loaded = CheckPlace::load(&saved, usable);
                assert_eq!(job.place, loaded);
                job.place = loaded;
            }
        }
        let mut running = vec![];
        let mut used = 0;
        for job in &jobs {
            let bytes = job.usage(tick);
            if bytes > 0 {
                used += bytes;
                if change != Change::ForgetReservation {
                    running.push(job.place);
                }
            }
        }
        for job in jobs.iter_mut().take(1 + usize::from(tick >= delay)) {
            let room = CheckRoom {
                places: &running,
                usable,
                free: limit.saturating_sub(used),
                cap: WIDTH,
            };
            if job.start.is_none() && room.admits(&job.place) {
                job.start = Some(tick);
                job.place.is_running = true;
                running.push(job.place);
                used += job.usage(tick);
            }
        }
        peak = peak.max(used);
        if used > usable {
            return Err(Failure::Overlap);
        }
    }
    assert_eq!(jobs[0].start, Some(0));
    if jobs[1].start.is_none_or(|at| at > LIFE) {
        return Err(Failure::Stalled);
    }
    Ok(peak)
}

fn interrupted(change: Change) -> Result<(), Failure> {
    let mut window = CheckWindow::load([0, 0], WIDTH);
    assert_eq!(window.cap(), WIDTH);
    for _ in 0..2 {
        let width = if change == Change::CountWaveTwice {
            window.cap()
        } else {
            WIDTH
        };
        window.finish(width, width, CheckResult::Crowded, WIDTH, true);
    }
    if window.cap() != WIDTH / 2 {
        return Err(Failure::DoubleCut);
    }
    let saved = if change == Change::ForgetBackoff {
        [0, 0]
    } else {
        window.save()
    };
    window = CheckWindow::load(saved, WIDTH);
    if window.cap() != WIDTH / 2 {
        return Err(Failure::LostLimit);
    }
    for _ in 0..WIDTH * 4 {
        window.finish(WIDTH / 2, 1, CheckResult::Completed, WIDTH, false);
    }
    assert_eq!(window.cap(), WIDTH / 2);
    Ok(())
}

fn delivery(change: Change) -> Result<(), Failure> {
    let phase = Phase::Checking("patch".into());
    let decide = |base, gate| phase.decide("base", base, Some("patch"), gate, false);
    assert_eq!(decide("base", Gate::Running), Next::Wait);
    let current = if change == Change::IgnoreNewBase {
        "base"
    } else {
        "next"
    };
    if decide(current, Gate::Passed) != Next::Rebase {
        return Err(Failure::StaleMerge);
    }
    assert_eq!(decide("base", Gate::Passed), Next::Merge);
    let lost = Phase::Merging("patch".into());
    assert_eq!(
        lost.decide("base", "patch", None, Gate::Missing, false),
        Next::Monitor
    );
    Ok(())
}

fn spare_interleaving(delay: u64, change: Change) -> Result<(), Failure> {
    let limit = 10_000 * MIB;
    let usable = limit - CHECK_MARGIN_BYTES;
    let typical = 3800 * MIB;
    let small_spare = 1024 * MIB;
    let large_spare = 2500 * MIB;
    let running = [CheckPlace {
        ticket: 1,
        bytes: typical,
        is_running: true,
    }];
    let free = limit - typical;
    let room = CheckRoom {
        places: &running,
        usable,
        free,
        cap: 3,
    };
    assert!(room.spares(small_spare, typical));
    let with_small = [
        running[0],
        CheckPlace {
            ticket: 2,
            bytes: small_spare,
            is_running: true,
        },
    ];
    let arrived = CheckPlace {
        ticket: 3 + delay,
        bytes: typical,
        is_running: false,
    };
    let after_small = CheckRoom {
        places: &with_small,
        usable,
        free: free - small_spare,
        cap: 3,
    };
    if !after_small.admits(&arrived) {
        return Err(Failure::Stalled);
    }
    let reserve = if change == Change::SkipSpareRoom {
        1
    } else {
        typical
    };
    if room.spares(large_spare, reserve) {
        let with_large = [
            running[0],
            CheckPlace {
                ticket: 2,
                bytes: large_spare,
                is_running: true,
            },
        ];
        let crowded = CheckRoom {
            places: &with_large,
            usable,
            free: free - large_spare,
            cap: 3,
        };
        if !crowded.admits(&arrived) {
            return Err(Failure::SpareCrowded);
        }
    }
    Ok(())
}

fn scenario(delay: u64, restart: u64, change: Change) -> Result<(), Failure> {
    let small = pressure(5995 * MIB, delay, restart, change)?;
    let large = pressure(9000 * MIB, delay, restart, change)?;
    assert_eq!(small, 3800 * MIB);
    assert_eq!(large, 7600 * MIB);
    spare_interleaving(delay, change)?;
    interrupted(change)?;
    delivery(change)
}

fn retries() {
    use symbiote_core::Action::{Prove, Verify};
    use symbiote_core::schedule::exhausted_verification;
    let oom = (Verify, "interrupted", Some("machine_out_of_memory"));
    let proved = (Prove, "passed", None);
    let ok = (Verify, "passed", None);
    let disk = (Verify, "interrupted", Some("machine_out_of_disk"));
    let history = [
        oom, proved, oom, disk, proved, oom, ok, oom, oom, proved, oom,
    ];
    for (n, expected) in [
        false, false, false, false, false, true, false, false, false, false, true,
    ]
    .into_iter()
    .enumerate()
    {
        let over = exhausted_verification(history[..=n].iter().copied());
        assert_eq!(over, expected, "wrong retry at {n}");
    }
    assert!(!exhausted_verification([proved; 5].into_iter()));
}

pub(super) fn replay(seed: u64) -> Result<usize> {
    retries();
    let mut stream = Stream(seed);
    for delay in [0, 1, 41, 43, 99]
        .into_iter()
        .chain((0..32).map(|_| stream.next() % 120))
    {
        for restart in [0, delay, 119, 120, 239, 240] {
            let outcome = scenario(delay, restart, Change::None);
            ensure!(
                outcome.is_ok(),
                "seed {seed} delay {delay} restart {restart}: {outcome:?}"
            );
        }
    }
    let changes = [
        (Change::ForgetReservation, Failure::Overlap),
        (Change::CountWaveTwice, Failure::DoubleCut),
        (Change::ForgetBackoff, Failure::LostLimit),
        (Change::IgnoreNewBase, Failure::StaleMerge),
        (Change::SkipSpareRoom, Failure::SpareCrowded),
    ];
    for (change, expected) in changes {
        let observed = scenario(43, 41, change);
        ensure!(
            observed == Err(expected),
            "escaped {expected:?}: {observed:?}"
        );
    }
    assert!(changes.len() > 1);
    Ok(changes.len())
}
