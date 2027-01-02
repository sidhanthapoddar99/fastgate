use super::*;

fn at(ms: u64, busy: u64, total: u64) -> Reading {
    Reading {
        since_ms: None,
        boot_ms: ms,
        ticks: CpuTicks {
            busy,
            total,
            cpus: 32,
        },
        before: BTreeMap::new(),
        after: BTreeMap::new(),
        allowed: Vec::new(),
        own_us: None,
    }
}

#[test]
fn the_newest_reading_a_window_old_is_the_reference() {
    let ring = [at(1_000, 0, 0), at(9_000, 0, 0), at(9_800, 0, 0)];
    assert_eq!(pick(&ring, 10_000, &[]).map(|r| r.boot_ms), Some(9_000));
    assert_eq!(
        pick(&ring[2..], 10_000, &[]).map(|r| r.boot_ms),
        Some(9_800)
    );
    // A reading younger than MIN_MS is skipped in favour of an older stored reading rather than waiting.
    let young_and_old = [at(1_000, 0, 0), at(9_950, 0, 0)];
    assert_eq!(
        pick(&young_and_old, 10_000, &[]).map(|r| r.boot_ms),
        Some(1_000)
    );
    assert!(
        pick(&ring[2..], 9_900, &[]).is_none(),
        "100 ms is too short"
    );
    // Older than KEEP_MS must be dropped rather than averaged over an arbitrarily long gap.
    assert!(
        pick(&ring[..1], 20_000, &[]).is_none(),
        "reading older than KEEP_MS must not be picked"
    );
}

/// A look at a run's cores counts only when both counters ran on over about one interval.
#[test]
fn a_look_at_the_cores_needs_both_counters_over_a_short_time() {
    let read = |ms: u64, used: Option<u64>, busy: u64, total: u64| {
        let used = BTreeMap::from_iter(used.map(|used| ("run".to_owned(), used)));
        Reading {
            before: used.clone(),
            after: used,
            ..at(ms, busy, total)
        }
    };
    let from = read(1_000, Some(500_000), 100, 1_000);
    let seen = |to: Reading| cores::between(&from, &to).map(|busy| (busy.run, busy.machine));
    let quarter = || read(1_250, Some(1_000_000), 300, 1_800);
    assert_eq!(seen(quarter()), Some((2.0, 8.0)));
    assert_eq!(seen(read(1_250, None, 300, 1_800)), None, "no slice");
    assert_eq!(seen(read(1_250, Some(1), 300, 1_800)), None, "it jumped");
    assert_eq!(seen(read(1_250, Some(1_000_000), 50, 1_800)), None);
    assert_eq!(seen(read(1_100, Some(1_000_000), 300, 1_800)), None);
    let late = read(1_600, Some(1_000_000), 300, 1_800);
    assert_eq!(seen(late), None, "it says nothing of the last interval");
}

/// A run that has waited for its own window sets the readings aside that another run was not there
/// for, unless no later one can begin a window. A run in its first second sets none aside.
#[test]
fn a_run_with_its_own_window_measures_from_inside_the_life_of_every_run() {
    let live = |age_ms: u64, grown_ms: Option<u64>| Live {
        lease: fixture_lease("peer", 4),
        memory_now: None,
        held: 0,
        in_limits: 0,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms,
        grown_ms,
        narrowed_at_ms: None,
        promised: None,
        slice: None,
    };
    let kept_beside = |leases: &[Live], readings: &[u64]| {
        let mut ring = Ring {
            readings: readings.iter().map(|ms| at(*ms, 0, 0)).collect(),
            ..Ring::default()
        };
        let early = ring.take_early(10_000, leases);
        assert_eq!(early.len() + ring.readings.len(), readings.len());
        let kept: Vec<u64> = ring.readings.iter().map(|r| r.boot_ms).collect();
        kept
    };
    let kept = |ages: &[u64], readings: &[u64]| {
        let leases: Vec<Live> = ages.iter().map(|age_ms| live(*age_ms, None)).collect();
        kept_beside(&leases, readings)
    };
    assert_eq!(kept(&[60_000, 4_900], &[5_000, 9_500]), [9_500]);
    assert_eq!(kept(&[60_000, 900], &[5_000, 9_500]), [5_000, 9_500]);
    assert_eq!(kept(&[4_900], &[5_000, 9_900]), [5_000, 9_900]);
    // A run that has just taken more threads used none of them before.
    let grown = [live(60_000, Some(4_900))];
    assert_eq!(kept_beside(&grown, &[5_000, 9_500]), [9_500]);
}

pub(super) fn sample_at(ms: u64, busy: u64, total: u64) -> Reading {
    Reading {
        since_ms: None,
        boot_ms: ms,
        ticks: CpuTicks {
            busy,
            total,
            cpus: 8,
        },
        before: BTreeMap::new(),
        after: BTreeMap::new(),
        allowed: Vec::new(),
        own_us: None,
    }
}

fn schedule_single(
    busy: f64,
    window: Option<u64>,
    load1: f64,
    now_ms: u64,
) -> fastgate_schedule::schedule::Verdict {
    schedule_with((6, 2), &[], true, busy, window, load1, now_ms)
}

pub(super) fn schedule_with(
    (budget_threads, reserve_threads): (u32, u32),
    leases: &[Live],
    waits: bool,
    busy: f64,
    window: Option<u64>,
    load1: f64,
    now_ms: u64,
) -> fastgate_schedule::schedule::Verdict {
    let mut ticket = fastgate_schedule::model::Ticket::fixture("ask", budget_threads, 1);
    ticket.ask.threads_min = 1;
    let budget = (budget_threads, reserve_threads);
    schedule_ticket(ticket, budget, leases, waits, (busy, window, load1), now_ms)
}

fn schedule_ticket(
    ticket: fastgate_schedule::model::Ticket,
    (budget_threads, reserve_threads): (u32, u32),
    leases: &[Live],
    waits: bool,
    (busy, window, load1): (f64, Option<u64>, f64),
    now_ms: u64,
) -> fastgate_schedule::schedule::Verdict {
    use fastgate_schedule::model::{Budget, Machine};
    use fastgate_schedule::schedule::{Patience, Waiter, plan};

    let budget = Budget {
        threads: budget_threads,
        reserve_threads,
        memory: 12 << 30,
        reserve_memory: 2 << 30,
        floor: 1 << 30,
        starve_after_ms: 60_000,
    };
    let machine = Machine {
        threads: 8,
        memory_total: 16 << 30,
        memory_available: 16 << 30,
        load1,
        busy_threads: busy,
        cpu_window_ms: window,
        allowed: None,
        memory_full10: None,
    };
    let waiter = Waiter {
        ticket,
        bounds: Vec::new(),
        patience: if waits { Patience::Its } else { Patience::None },
    };
    plan(&budget, &machine, leases, &[waiter], now_ms)
        .entries
        .into_iter()
        .next()
        .expect("one waiter verdict")
        .1
}

#[test]
fn stale_idle_reading_never_over_grants_on_busy_host() {
    use fastgate_schedule::schedule::Verdict;

    // 1. Idle-to-busy after a 1-hour gap: 8-thread build ran for 20s before admission.
    // The expired reading must be dropped and the current load signal must prevent over-granting.
    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 100_000)],
        boot_id: "boot".into(),
    };
    let now = sample_at(3_601_000, 16_000, 2_980_000);
    let (busy, window) = measure_with(&mut ring, now, &mut [], 2.3, Some(9), Some((6, 2)), None);
    assert!(window.is_none());
    assert!((busy - 8.0).abs() < 1e-9, "{busy}");
    let verdict = schedule_single(busy, window, 2.3, 3_601_000);
    assert!(
        matches!(verdict, Verdict::Waits { .. }),
        "idle-to-busy gap must not grant onto a saturated 8-CPU host: {verdict:?}"
    );

    // 2. Busy-to-idle after a 1-hour gap: expired busy reading is dropped; bounded initial grant
    // follows current load, and once 200 ms elapse the fresh delta grants full width.
    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 100_000, 100_000)],
        boot_id: "boot".into(),
    };
    let t0 = sample_at(3_601_000, 2_960_000, 2_980_000);
    let (busy, window) = measure_with(&mut ring, t0, &mut [], 5.5, Some(1), Some((6, 2)), None);
    assert!(window.is_none());
    let verdict = schedule_single(busy, window, 5.5, 3_601_000);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 2, .. }),
        "busy-to-idle gap should give bounded initial grant: {verdict:?}"
    );
    let t1 = sample_at(3_601_500, 2_960_000, 2_980_400);
    let (busy, window) = measure_with(&mut ring, t1, &mut [], 5.0, Some(1), Some((6, 2)), None);
    assert_eq!(window, Some(500));
    assert!((busy - 0.0).abs() < 1e-9, "{busy}");
    let verdict = schedule_single(busy, window, 5.0, 3_601_500);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 6, .. }),
        "fresh 500 ms idle delta must grant full 6 threads: {verdict:?}"
    );
}

/// Measures with readings handed out in turn, counting the waits.
fn measured_from(
    ring: &mut Ring,
    load1: f64,
    running: Option<u32>,
    readings: Vec<Reading>,
) -> ((f64, Option<u64>), usize, std::time::Duration) {
    let mut readings = readings.into_iter();
    let mut waited = std::time::Duration::ZERO;
    let mut reads = 0;
    let measured = measure_from(
        ring,
        &mut [],
        (load1, Some((8, 0))),
        None,
        &mut |_| {
            reads += 1;
            Ok((readings.next().expect("a reading"), running))
        },
        &mut |window| waited += window,
    )
    .expect("measured");
    (measured, reads, waited)
}

/// A run admitted 26 s after a busy one finds the ring stale, and the one-minute
/// load still carries the run that ended. A short measured window shows the machine idle, so the
/// run gets every thread, not the six the load average left.
#[test]
fn a_run_admitted_soon_after_a_busy_one_gets_its_full_grant() {
    use fastgate_schedule::schedule::Verdict;

    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 10_000)],
        boot_id: "boot".into(),
    };
    let first = sample_at(27_000, 200_000, 220_000);
    let later = sample_at(27_250, 200_000, 220_200);
    let ((busy, window), reads, waited) =
        measured_from(&mut ring, 1.5, Some(1), vec![first, later]);
    assert_eq!(reads, 2);
    assert!(
        waited >= std::time::Duration::from_millis(MIN_MS),
        "{waited:?}"
    );
    assert_eq!(window, Some(250));
    let verdict = schedule_with((8, 0), &[], true, busy, window, 1.5, 27_250);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 8, .. }),
        "{busy} busy: {verdict:?}"
    );
}

/// An admission that waited leaves a reading to measure from, so the next one, a moment later, does
/// not wait as well.
#[test]
fn the_admission_after_one_that_waited_takes_no_wait() {
    let mut ring = Ring::default();
    let first = sample_at(5_000, 0, 10_000);
    let later = sample_at(5_250, 0, 10_200);
    measured_from(&mut ring, 4.0, Some(1), vec![first, later]);
    let next = sample_at(5_260, 0, 10_208);
    let ((busy, window), reads, _) = measured_from(&mut ring, 4.0, Some(1), vec![next]);
    assert_eq!((reads, window), (1, Some(260)));
    assert!(busy < 1e-9, "{busy}");
}

/// A status read, or an admission that needed no wait, leaves one reading that is too young to
/// measure from. The next admission waits for its window and does not guess.
#[test]
fn a_reading_too_young_to_measure_from_does_not_stand_for_a_window() {
    let now = sample_at(5_100, 0, 10_080);
    let later = sample_at(5_350, 0, 10_280);
    let mut looked = Ring::default();
    look(&mut looked, &mut [], 4.0, None, |_| {
        Ok((sample_at(5_000, 0, 10_000), Some(1)))
    })
    .expect("measured");
    let mut quiet = Ring::default();
    measured_from(&mut quiet, 0.0, Some(1), vec![sample_at(5_000, 0, 10_000)]);
    for mut ring in [looked, quiet] {
        let readings = vec![now.clone(), later.clone()];
        let ((busy, window), reads, _) = measured_from(&mut ring, 4.0, Some(1), readings);
        assert_eq!((reads, window), (2, Some(350)));
        assert!(busy < 1e-9, "{busy}");
    }
}

/// A platform without a count of running threads would start on half its threads, so it measures the
/// short window too, and a quiet machine gives every thread.
/// So does a ring whose reading is too old for such a platform to measure from.
#[test]
fn a_platform_without_a_running_count_measures_before_it_halves_a_grant() {
    let old = Ring {
        readings: vec![sample_at(1_000, 0, 6_800)],
        ..Ring::default()
    };
    for mut ring in [Ring::default(), old] {
        let first = sample_at(5_000, 0, 10_000);
        let later = sample_at(5_250, 0, 10_200);
        let ((busy, window), reads, _) = measured_from(&mut ring, 0.0, None, vec![first, later]);
        assert_eq!((busy, window, reads), (0.0, Some(250), 2));
    }
}

/// A reader such as the status view reads its ring as it is: on a stale ring and a loaded
/// machine it takes one reading and no window, because only admission waits for one.
#[test]
fn a_status_read_takes_no_wait_on_a_stale_ring() {
    let mut window = CpuWindow {
        ring: Ring {
            readings: vec![sample_at(1_000, 0, 10_000)],
            ..Ring::default()
        },
    };
    let mut reads = 0;
    let before = pauses();
    window
        .look(&mut [], 1.5, |_| {
            reads += 1;
            Ok((sample_at(27_000, 200_000, 220_000), Some(1)))
        })
        .expect("measured");
    assert_eq!(reads, 1);
    assert_eq!(pauses(), before, "a reader waited");
}

/// A quiet machine with no fresh reading is admitted at once: the load fallback lowers nothing,
/// so nothing is worth a wait.
#[test]
fn a_quiet_machine_with_a_stale_ring_is_admitted_without_a_wait() {
    let mut ring = Ring::default();
    let ((busy, _), reads, waited) =
        measured_from(&mut ring, 0.2, Some(1), vec![sample_at(5_000, 0, 10_000)]);
    assert_eq!((reads, waited), (1, std::time::Duration::ZERO));
    assert!(busy < 0.5, "{busy}");
}

/// A cold queue whose only load is a live peer's own grant is admitted at once: that load is
/// fastgate's, so it lowers nothing the grant does not already charge.
#[test]
fn a_peers_own_load_takes_no_wait() {
    let mut live = Live {
        lease: fixture_lease("peer", 8),
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms: 5_000,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    };
    let mut ring = Ring::default();
    let mut reads = 0;
    measure_from(
        &mut ring,
        std::slice::from_mut(&mut live),
        (8.0, Some((8, 0))),
        None,
        &mut |_| {
            reads += 1;
            Ok((sample_at(5_000, 0, 10_000), Some(9)))
        },
        &mut |_| panic!("waited"),
    )
    .expect("measured");
    assert_eq!(reads, 1);
}

/// Work outside fastgate that the short window sees still lowers the grant.
#[test]
fn outside_work_the_short_window_sees_still_counts() {
    let mut ring = Ring::default();
    let first = sample_at(5_000, 0, 10_000);
    // Two of eight processors busy over the window.
    let later = sample_at(5_250, 50, 10_200);
    let ((busy, window), reads, _) = measured_from(&mut ring, 2.0, Some(3), vec![first, later]);
    assert_eq!((reads, window), (2, Some(250)));
    assert!((busy - 2.0).abs() < 1e-9, "{busy}");
}

#[test]
fn empty_ring_and_warm_reclaim_schedule_from_live_signal() {
    use fastgate_schedule::schedule::Verdict;

    // Empty ring: busy host waits; idle host grants full 6 threads immediately.
    let mut empty_busy = Ring::default();
    let (busy, window) = measure_with(
        &mut empty_busy,
        sample_at(5_000, 0, 10_000),
        &mut [],
        1.0,
        Some(9),
        Some((6, 2)),
        None,
    );
    let verdict = schedule_single(busy, window, 1.0, 5_000);
    assert!(matches!(verdict, Verdict::Waits { .. }), "{verdict:?}");

    let mut empty_idle = Ring::default();
    let (busy, window) = measure_with(
        &mut empty_idle,
        sample_at(5_000, 0, 10_000),
        &mut [],
        0.0,
        Some(1),
        Some((6, 2)),
        None,
    );
    let verdict = schedule_single(busy, window, 0.0, 5_000);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 6, .. }),
        "{verdict:?}"
    );

    // First admission after reclaim within KEEP_MS reuses the stored reading directly.
    let (busy, window) = measure_with(
        &mut empty_idle,
        sample_at(5_500, 0, 10_400),
        &mut [],
        0.0,
        Some(1),
        Some((6, 2)),
        None,
    );
    assert_eq!(window, Some(500));
    let verdict = schedule_single(busy, window, 0.0, 5_500);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 6, .. }),
        "{verdict:?}"
    );
}

#[test]
fn unavailable_running_count_allows_bounded_initial_grant_and_no_wait() {
    use fastgate_schedule::schedule::Verdict;

    // Empty ring on a host with CPU counters but no live runnable count (e.g. Windows):
    // must allow a bounded initial grant (3 of 6) and let --no-wait succeed.
    let mut empty = Ring::default();
    let (busy, window) = measure_with(
        &mut empty,
        sample_at(5_000, 0, 10_000),
        &mut [],
        0.0,
        None,
        Some((6, 2)),
        None,
    );
    assert!(window.is_none());
    assert!(matches!(
        schedule_with((6, 2), &[], true, busy, window, 0.0, 5_000),
        Verdict::Granted { threads: 3, .. }
    ));
    assert!(matches!(
        schedule_with((6, 2), &[], false, busy, window, 0.0, 5_000),
        Verdict::Granted { threads: 3, .. }
    ));

    // Expired 1-hour ring with running=None also gives a bounded initial grant (and --no-wait).
    let mut expired = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 100_000)],
        boot_id: "boot".into(),
    };
    let (busy, window) = measure_with(
        &mut expired,
        sample_at(3_601_000, 16_000, 2_980_000),
        &mut [],
        0.0,
        None,
        Some((6, 2)),
        None,
    );
    assert!(window.is_none());
    assert!(matches!(
        schedule_with((6, 2), &[], false, busy, window, 0.0, 3_601_000),
        Verdict::Granted { threads: 3, .. }
    ));

    // Tight 1-thread budget with zero reserve still admits a --no-wait 1-thread request.
    let mut tight = Ring::default();
    let (busy, window) = measure_with(
        &mut tight,
        sample_at(5_000, 0, 10_000),
        &mut [],
        0.0,
        None,
        Some((1, 0)),
        None,
    );
    assert!(matches!(
        schedule_with((1, 0), &[], false, busy, window, 0.0, 5_000),
        Verdict::Granted { threads: 1, .. }
    ));
}

pub(super) fn fixture_lease(run: &str, threads: u32) -> fastgate_schedule::model::Lease {
    use fastgate_schedule::model::{Class, Lease, Ticket};
    let mut ticket = Ticket::fixture(run, threads, 256 << 20);
    ticket.who.class = Class::Edit;
    Lease::fixture(ticket, threads)
}

#[test]
fn unavailable_running_count_respects_existing_grants_and_load1() {
    use fastgate_schedule::schedule::Verdict;

    let mut held = vec![Live {
        lease: fixture_lease("peer", 2),
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms: 5_000,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    }];
    let mut empty = Ring::default();
    let (busy, window) = measure_with(
        &mut empty,
        sample_at(5_000, 0, 10_000),
        &mut held,
        0.0,
        None,
        Some((6, 2)),
        None,
    );
    assert!(matches!(
        schedule_with((6, 2), &held, false, busy, window, 0.0, 5_000),
        Verdict::Granted { threads: 1, .. }
    ));

    // High load1 still causes waiting even when running=None.
    let mut loaded = Ring::default();
    let (busy, window) = measure_with(
        &mut loaded,
        sample_at(5_000, 0, 10_000),
        &mut [],
        8.0,
        None,
        Some((6, 2)),
        None,
    );
    assert!(matches!(
        schedule_with((6, 2), &[], true, busy, window, 8.0, 5_000),
        Verdict::Waits { .. }
    ));
}

/// A run of `threads` threads that got them `age_ms` ago. An orphan is a child whose parent is gone.
fn held(threads: u32, age_ms: u64, orphan: bool) -> Live {
    let mut lease = fixture_lease("peer", threads);
    if orphan {
        let parent = fastgate_schedule::model::Ticket::fixture("gone", threads, 1);
        lease.ticket.parent = Some(parent.registration());
        lease.ticket.seq = parent.seq + 1;
    }
    Live {
        lease,
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    }
}

/// Its four busy threads are its own grant, whichever way the machine is measured. Counted as work
/// outside fastgate too, they would leave the next run none of the four threads that are free.
#[test]
fn a_child_whose_parent_is_gone_is_charged_once_as_any_other_run() {
    use fastgate_schedule::schedule::Verdict;

    // How the machine is measured, how long the child has run, the busy ticks of a long window
    // when there is one, and the count of running threads when the platform has one.
    let ways = [
        ("no reading", 9_500, None, Some(5)),
        ("a burst in a long window", 500, Some(4_000), Some(5)),
        ("no count of running threads", 9_500, Some(36_000), None),
    ];
    for (way, age_ms, ticks, running) in ways {
        for orphan in [false, true] {
            let mut leases = [held(4, age_ms, orphan)];
            let mut ring = Ring {
                readings: ticks
                    .map(|_| sample_at(1_000, 0, 100_000))
                    .into_iter()
                    .collect(),
                ..Ring::default()
            };
            let now = sample_at(10_000, ticks.unwrap_or(0), 172_000);
            let (busy, window) =
                measure_with(&mut ring, now, &mut leases, 0.0, running, None, None);
            let verdict = schedule_with((6, 2), &leases, true, busy, window, 0.0, 10_000);
            assert!(
                matches!(verdict, Verdict::Granted { threads: 4, .. }),
                "{way}, orphan {orphan}: busy={busy}, {verdict:?}"
            );
        }
    }
}

/// What the next run is offered on 8 cores, 2 of them the reserve, beside a run that went from 6
/// threads to 3 at `narrowed` and used 6 cores all the time from 9.0 to 10.1 seconds. Other programs
/// used `others` cores then, and `runs` threads run at its end.
fn offered_beside_a_narrowed_run(narrowed: u64, others: u64, runs: u32) -> Option<u32> {
    use fastgate_schedule::model::Kept;
    use fastgate_schedule::schedule::Verdict;

    let mut peer = held(6, 60_000, false);
    (peer.remaining_threads, peer.narrowed_at_ms) = (Some(3), Some(narrowed));
    peer.lease.kept = Some(Kept {
        threads: 2,
        memory: 0,
        floor: 0,
    });
    let key = registration_key(&peer);
    let mut from = sample_at(9_000, 0, 0);
    let mut now = sample_at(10_100, 1_100 * (6 + others), 1_100 * 8);
    from.after.insert(key.clone(), 0);
    now.before.insert(key, 6 * 1_100_000);
    let mut ring = Ring {
        readings: vec![from],
        ..Ring::default()
    };
    let mut leases = [peer];
    let (busy, window) = measure_with(&mut ring, now, &mut leases, 0.0, Some(runs), None, None);
    match schedule_with((6, 2), &leases, true, busy, window, 0.0, 10_100) {
        Verdict::Granted { threads, .. } => Some(threads),
        Verdict::Waits { .. } => None,
    }
}

/// The next run may have the threads at once, not only after a window in which nobody used them.
#[test]
fn threads_that_a_run_gave_back_are_free_although_it_used_them_in_the_window() {
    for narrowed in [9_001, 9_500, 10_100] {
        let offered = offered_beside_a_narrowed_run(narrowed, 0, 4);
        assert_eq!(offered, Some(3), "at {narrowed}");
    }
}

/// What a suite of 48 core seconds does on 8 cores, 2 of them the reserve, beside another run of that
/// suite. The other one used 6 cores until its last program ended at `ended`, 200 ms after it went
/// down to 2 threads, and nothing has recorded its end yet. Its counter went with its last program.
/// `now` is 10.1 seconds, and the last look with a counter was 100 ms before the end.
fn beside_a_run_whose_programs_ended(ended: u64) -> fastgate_schedule::schedule::Verdict {
    let pace = fastgate_schedule::model::Pace::new(8_700, 48_000_000);
    let mut peer = held(6, 9_000, false);
    (peer.remaining_threads, peer.narrowed_at_ms) = (Some(2), Some(ended - 200));
    peer.lease.ticket.pace = pace;
    peer.lease.kept = Some(fastgate_schedule::model::Kept {
        threads: 2,
        memory: 0,
        floor: 0,
    });
    let key = registration_key(&peer);
    let look = |ms: u64| {
        let mut reading = sample_at(ms, 6 * ms.min(ended), 8 * ms);
        let counts = ms < ended;
        reading.after = counts
            .then(|| (key.clone(), 6_000 * ms))
            .into_iter()
            .collect();
        reading
    };
    let looks = [7_000, 7_900, 9_000, ended - 100];
    let mut ring = Ring {
        readings: looks.into_iter().map(look).collect(),
        ..Ring::default()
    };
    let mut leases = [peer];
    let now = look(10_100);
    let (busy, window) = measure_with(&mut ring, now, &mut leases, 0.0, Some(1), None, None);
    let mut next = fastgate_schedule::model::Ticket::fixture("next", 8, 1);
    (next.ask.threads_min, next.pace) = (1, pace);
    schedule_ticket(next, (6, 2), &leases, true, (busy, window, 0.0), 10_100)
}

/// The load of the last second is the run's own, and it ends in a moment, so the next one waits for
/// all of its threads. Counted as other programs' load, it left the next run 3 threads.
#[test]
fn a_run_whose_programs_have_just_ended_still_counts_with_what_it_used() {
    use fastgate_schedule::schedule::{Reason, Verdict};

    let waits = beside_a_run_whose_programs_ended(10_000);
    let (need, free, outside) = (6, 4, None);
    let all = Reason::Threads {
        need,
        free,
        outside,
    };
    assert!(
        matches!(&waits, Verdict::Waits { reason, .. } if *reason == all),
        "{waits:?}"
    );
}

/// Its command can hang or be killed before it records the end. Nothing waits for that run once a
/// window shows none of its use.
#[test]
fn a_run_whose_programs_ended_long_ago_holds_nobody_back() {
    use fastgate_schedule::schedule::Verdict;

    let starts = beside_a_run_whose_programs_ended(8_000);
    assert!(
        matches!(starts, Verdict::Granted { threads: 6, .. }),
        "{starts:?}"
    );
}

/// The parent's counter has it all, so taking it off the machine's busy cores for the child too would
/// hide as much of what other programs use.
#[test]
fn a_child_that_gave_threads_back_takes_nothing_off_the_busy_cores() {
    for (orphan, busy) in [(false, 3.0), (true, 6.0)] {
        let mut lease = held(6, 60_000, orphan);
        (lease.remaining_threads, lease.narrowed_at_ms) = (Some(3), Some(9_500));
        let key = registration_key(&lease);
        let mut from = sample_at(9_000, 0, 0);
        let mut to = sample_at(10_000, 6_000, 8_000);
        from.after.insert(key.clone(), 0);
        to.before.insert(key, 6_000_000);
        let (measured, _) = rates(&from, &to, std::slice::from_mut(&mut lease));
        assert!((measured - busy).abs() < 1e-9, "{orphan}: {measured}");
    }
}

/// The window began after the run gave the threads back, so it uses 6 cores on 3 threads.
#[test]
fn a_run_that_uses_more_than_it_kept_is_charged_for_what_it_uses() {
    for narrowed in [5_000, 9_000] {
        let offered = offered_beside_a_narrowed_run(narrowed, 0, 7);
        assert_eq!(offered, None, "at {narrowed}");
    }
}

/// The first two cores of other programs fit in the reserve. The threads that came free are not
/// theirs, whether they were busy for the whole window or have just begun.
#[test]
fn other_programs_beside_a_run_that_gave_threads_back_still_count() {
    let in_the_window = |others, runs| offered_beside_a_narrowed_run(9_500, others, runs);
    assert_eq!(in_the_window(2, 6), Some(3), "both in the reserve");
    // The run has 3 threads, one more reads the count, and the rest are other programs'.
    assert_eq!(in_the_window(0, 3 + 3 + 1), Some(2), "one beyond it");
}

/// Another program has just begun on 5 cores, so all 8 are busy: its 5 and the 3 that the run kept.
#[test]
fn a_full_machine_offers_nothing_after_a_run_gave_threads_back() {
    let running = 5 + 3 + 1;
    assert_eq!(offered_beside_a_narrowed_run(9_500, 0, running), None);
}

/// A run without a counter that idled for most of a long window and is busy now is charged for what
/// it uses now, not for the average of the window.
#[test]
fn a_run_without_a_counter_is_charged_for_what_runs_now() {
    for orphan in [false, true] {
        let leases = [held(4, 9_500, orphan)];
        let busy = guard_long_window(1.0, Some(9_000), 8, Some(5), &leases);
        assert!((busy - 4.0).abs() < 1e-9, "orphan {orphan}: {busy}");
    }
}

/// It had no thread before it started, so a window of its own begins after that, as beside any
/// other run.
#[test]
fn a_child_whose_parent_is_gone_sets_the_readings_from_before_it_aside() {
    for orphan in [false, true] {
        let mut ring = Ring {
            readings: vec![at(5_000, 0, 0), at(9_500, 0, 0)],
            ..Ring::default()
        };
        let early = ring.take_early(10_000, &[held(4, 4_900, orphan)]);
        let early: Vec<u64> = early.iter().map(|r| r.boot_ms).collect();
        assert_eq!(early, [5_000], "orphan {orphan}");
    }
}

#[test]
fn long_window_just_inside_cutoff_respects_live_runnable_count() {
    use fastgate_schedule::schedule::Verdict;

    // 9-second window (just inside 10s KEEP_MS): idle 8s then 8-thread saturation for 1s.
    // Raw 9s average is 8_000 / 72_000 * 8 = 0.89 threads, which the reserve would hide.
    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 100_000)],
        boot_id: "boot".into(),
    };
    let (busy, window) = measure_with(
        &mut ring,
        sample_at(10_000, 8_000, 172_000),
        &mut [],
        1.0,
        Some(9),
        Some((6, 2)),
        None,
    );
    assert_eq!(window, Some(9_000));
    let verdict = schedule_single(busy, window, 1.0, 10_000);
    assert!(
        matches!(verdict, Verdict::Waits { .. }),
        "9s window with live saturation (running=9) must wait instead of granting all 6: busy={busy}, {verdict:?}"
    );

    // Active fastgate lease of 4 threads started 500 ms ago with running=5 (no outside work)
    // is not double-charged.
    let mut held = vec![Live {
        lease: fixture_lease("peer", 4),
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms: 500,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    }];
    let mut ring_lease = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 100_000)],
        boot_id: "boot".into(),
    };
    let (busy, window) = measure_with(
        &mut ring_lease,
        sample_at(10_000, 4_000, 172_000),
        &mut held,
        0.5,
        Some(5),
        Some((6, 2)),
        None,
    );
    assert_eq!(window, Some(9_000));
    assert!(
        (busy - 4_000.0 / 72_000.0 * 8.0).abs() < 1e-9,
        "live fastgate lease must not inflate host busy on a long window: {busy}"
    );
    let verdict = schedule_with((6, 2), &held, true, busy, window, 0.5, 10_000);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 2.., .. }),
        "live fastgate lease must not be double-charged on a long window: busy={busy}, {verdict:?}"
    );
}

#[test]
fn older_idle_measured_lease_cannot_hide_burst_and_long_windows_without_running_cap_grant() {
    use fastgate_schedule::schedule::Verdict;

    // 9s window with a 4-thread lease old enough to share whose measured cgroup CPU is 0.0,
    // plus an 8-thread outside burst (running=9). The asleep lease must not hide 4 threads of
    // outside saturation.
    let asleep_lease = fixture_lease("asleep", 4);
    let key = format!("{}+{}", asleep_lease.run(), asleep_lease.ticket.seq);
    let mut held = vec![Live {
        lease: asleep_lease,
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms: 9_500,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    }];
    let mut prev = sample_at(1_000, 0, 100_000);
    prev.after.insert(key.clone(), 500_000);
    let mut now = sample_at(10_000, 8_000, 172_000);
    now.before.insert(key, 500_000);
    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![prev],
        boot_id: "boot".into(),
    };
    let (busy, window) = measure_with(&mut ring, now, &mut held, 1.0, Some(9), Some((6, 2)), None);
    assert_eq!(window, Some(9_000));
    assert_eq!(held[0].cpu_threads, Some(0.0));
    let verdict = schedule_with((6, 2), &held, true, busy, window, 1.0, 10_000);
    assert!(
        matches!(verdict, Verdict::Waits { .. }),
        "asleep measured lease must not hide 8-thread saturation on a 9s window: busy={busy}, {verdict:?}"
    );

    // Without live runnable-thread telemetry (running=None, e.g. Windows), a 9s window falls back
    // to the bounded initial grant (3 of 6) rather than granting all 6 on a diluted average.
    let mut win_ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 100_000)],
        boot_id: "boot".into(),
    };
    let (busy, window) = measure_with(
        &mut win_ring,
        sample_at(10_000, 8_000, 172_000),
        &mut [],
        0.0,
        None,
        Some((6, 2)),
        None,
    );
    assert!(window.is_none());
    let verdict = schedule_with((6, 2), &[], true, busy, window, 0.0, 10_000);
    assert!(
        matches!(verdict, Verdict::Granted { threads: 3, .. }),
        "9s window with running=None must use bounded initial grant (3 of 6): busy={busy}, {verdict:?}"
    );

    // Saturated 9s window with running=None (8 of 8 busy for all 9s, load1=0):
    // must keep measured outside load (8.0) as a floor and wait rather than grant 3.
    let mut win_sat = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample_at(1_000, 0, 100_000)],
        boot_id: "boot".into(),
    };
    let (busy, window) = measure_with(
        &mut win_sat,
        sample_at(10_000, 72_000, 172_000),
        &mut [],
        0.0,
        None,
        Some((6, 2)),
        None,
    );
    assert!(window.is_none());
    assert!((busy - 8.0).abs() < 1e-9, "{busy}");
    let verdict = schedule_with((6, 2), &[], true, busy, window, 0.0, 10_000);
    assert!(
        matches!(verdict, Verdict::Waits { .. }),
        "saturated 9s window with running=None must keep measured load as floor and wait: busy={busy}, {verdict:?}"
    );
}

#[test]
fn busy_threads_are_the_busy_share_of_every_cpu() {
    let (busy, window) = rates(&at(0, 1_000, 10_000), &at(1_000, 1_800, 13_200), &mut []);
    assert_eq!(window, Some(1_000));
    assert!((busy - 8.0).abs() < 1e-9, "{busy}");
}

#[test]
fn only_a_complete_counter_window_proves_zero_busy_threads() {
    let first = at(0, 10, 100);
    assert_eq!(rates(&first, &at(500, 10, 200), &mut []), (0.0, Some(500)));
    for last in [at(500, 10, 100), at(500, 9, 200), at(500, 150, 200)] {
        assert_eq!(rates(&first, &last, &mut []), (32.0, None));
    }
}

#[test]
fn lease_credit_covers_only_the_inner_interval() {
    let mut from = at(10_000, 1, 2);
    let mut to = at(10_200, 4, 10);
    from.before.insert("run".into(), 300_000);
    from.after.insert("run".into(), 600_000);
    to.before.insert("run".into(), 650_000);
    to.after.insert("run".into(), 730_000);
    assert_eq!(lease_rate(&from, &to, "run"), Some(0.25));
    to.before.insert("run".into(), 599_999);
    assert_eq!(lease_rate(&from, &to, "run"), None);
}

/// A pause between the clock and the ticks of a reading stretches the machine's window but not the
/// time between the two clock readings. The lease's rate covers the whole window, so its work is
/// never credited twice over and outside work stays in sight.
#[test]
fn a_pause_inside_a_reading_gives_a_lease_no_extra_credit() {
    let used = |from: &mut Reading, to: &mut Reading| {
        from.after.insert("run".into(), 0);
        to.before.insert("run".into(), 8_000_000);
    };
    // The machine's ticks span 9.0 to 11.0 seconds, and the first clock came a second late.
    let (mut from, mut to) = (at(10_000, 0, 0), at(11_000, 2_400, 6_400));
    from.since_ms = Some(9_000);
    to.since_ms = Some(11_000);
    used(&mut from, &mut to);
    assert_eq!(lease_rate(&from, &to, "run"), Some(4.0));

    let taken = reading(&[], &[]).expect("a reading").0;
    let since = taken.since_ms.expect("the clock before the ticks");
    assert!(since <= taken.boot_ms, "{taken:?}");
}

/// A lease granted inside the window counts from zero. One that is older and has no first reading
/// may have used any of its CPU before the window, so it gets no rate.
#[test]
fn a_lease_granted_inside_the_window_is_credited_with_all_it_used() {
    use fastgate_schedule::model::{Lease, Ticket};

    let (from, mut to) = (at(10_000, 0, 0), at(11_000, 4_000, 8_000));
    let ticket = Ticket::fixture("new", 4, 1);
    let mut lease = Live {
        lease: Lease::fixture(ticket, 4),
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        cpu_threads: None,
        cpu_us: None,
        remaining_threads: None,
        age_ms: 600,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    };
    to.before.insert(registration_key(&lease), 1_500_000);
    rates(&from, &to, std::slice::from_mut(&mut lease));
    assert_eq!(lease.cpu_threads, Some(1.5));
    lease.age_ms = 1_000;
    rates(&from, &to, std::slice::from_mut(&mut lease));
    assert_eq!(lease.cpu_threads, None);
}

#[test]
fn wall_clock_cache_entries_cannot_be_used_as_boot_time_readings() {
    let legacy = r#"{"format":1,"readings":[{"at_ms":1234,"ticks":{"busy":4,"total":8,"cpus":2},"runs":{}}]}"#;
    assert!(serde_json::from_str::<Ring>(legacy).is_err());
    assert!(pick(&[at(2_000, 0, 0)], 1_000, &[]).is_none());
}

#[test]
fn the_ring_keeps_ten_seconds_of_readings_a_quarter_second_apart() {
    let mut ring = Ring::default();
    for ms in [0, 100, 300, 11_000] {
        keep(&mut ring, at(ms, 0, 0));
    }
    let kept: Vec<u64> = ring.readings.iter().map(|r| r.boot_ms).collect();
    assert_eq!(kept, vec![11_000]);
}

thread_local! {
    /// How many times this thread wrote `cpu.json`.
    pub(super) static WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times this thread waited for a window.
    pub(super) static PAUSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn writes() -> usize {
    WRITES.with(std::cell::Cell::get)
}

fn pauses() -> usize {
    PAUSES.with(std::cell::Cell::get)
}

fn sample(ms: u64) -> Reading {
    let mut r = at(ms, ms * 3, ms * 8);
    r.before.insert("run+1".into(), ms * 10);
    r.after.insert("run+1".into(), ms * 10 + 7);
    r
}

#[test]
fn a_ring_is_written_only_when_a_reading_is_added_or_dropped() {
    let temp = tempfile::tempdir().expect("temp");
    let store = Store::at(&temp.path().join("queue")).expect("store");
    let path = store.root.join(FILE);
    let before = writes();
    let mut ring = Ring {
        format: fastgate_schedule::model::FORMAT,
        readings: vec![sample(1_000), sample(1_300)],
        boot_id: "boot".into(),
    };
    store.write_ring(&ring, None).expect("first write");
    assert_eq!(writes() - before, 1);
    let first = std::fs::read(&path).expect("written");

    let stored = store.read_stored();
    ring = parse_ring(stored.as_deref(), "boot");
    assert_eq!(ring.readings.len(), 2, "read back");
    keep(&mut ring, sample(1_400));
    store
        .write_ring(&ring, stored.as_deref())
        .expect("unchanged");
    assert_eq!(
        writes() - before,
        1,
        "a look within the spacing adds nothing"
    );
    assert_eq!(std::fs::read(&path).expect("kept"), first);

    keep(&mut ring, sample(1_600));
    store.write_ring(&ring, stored.as_deref()).expect("added");
    assert_eq!(writes() - before, 2, "a new reading is written");
    let stored = store.read_stored();
    let kept = parse_ring(stored.as_deref(), "boot");
    assert_eq!(kept.readings.len(), 3);

    let mut ring = parse_ring(stored.as_deref(), "boot");
    keep(&mut ring, sample(11_500));
    store.write_ring(&ring, stored.as_deref()).expect("dropped");
    assert_eq!(writes() - before, 3, "dropping old readings is written");
    let stored = store.read_stored();
    assert_eq!(parse_ring(stored.as_deref(), "boot").readings.len(), 2);

    let mut other = parse_ring(stored.as_deref(), "next-boot");
    assert!(
        other.readings.is_empty(),
        "another boot's readings are not used"
    );
    other.boot_id = "next-boot".into();
    store
        .write_ring(&other, stored.as_deref())
        .expect("new boot");
    assert_eq!(writes() - before, 4, "a ring from another boot is replaced");

    std::fs::write(&path, b"not json").expect("garbage");
    let stored = store.read_stored();
    let ring = parse_ring(stored.as_deref(), "next-boot");
    store
        .write_ring(&ring, stored.as_deref())
        .expect("replaced");
    assert_eq!(writes() - before, 5, "an unreadable ring is replaced");
}

// Reads the machine's CPU counters, which only a host with them keeps.
#[cfg(all(test, target_os = "linux"))]
mod machine_counters {
    use super::*;

    /// Stores `reading`, ends `lease`, sets it aside, and returns the readings left in `cpu.json`.
    fn readings_after_reclaim(
        lease: &fastgate_schedule::model::Lease,
        reading: Reading,
    ) -> Vec<Reading> {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        let held = store.write_lease(&admission, lease).expect("lease");
        let boot = crate::store::boot_id().expect("boot");
        let ring = Ring {
            format: fastgate_schedule::model::FORMAT,
            readings: vec![reading],
            boot_id: boot.to_owned(),
        };
        store.write_ring(&ring, None).expect("reading");
        held.release().expect("ended");
        let scan = store.scan().expect("scan");
        assert_eq!(scan.dead, [store.lease_path(lease.run())], "it has ended");
        store.reclaim(&admission, &scan.dead).expect("set aside");
        parse_ring(store.read_stored().as_deref(), boot).readings
    }

    /// A child's CPU stays in its parent's count, so only a lease of its own spoils a reading.
    /// Nor does a kept service, which holds no threads and is counted as no lease.
    #[test]
    fn a_lease_that_ended_drops_the_readings_unless_a_parent_counts_it() {
        let mut lease = super::super::super::entries::tests::lease("ended", 1, 256 << 20);
        let after_top = readings_after_reclaim(&lease, sample(1_000));
        assert!(after_top.is_empty(), "{after_top:?}");
        let mut service = super::super::super::entries::tests::lease("service", 1, 256 << 20);
        service.grant.threads = 0;
        assert_eq!(readings_after_reclaim(&service, sample(1_000)).len(), 1);
        lease.ticket.seq = 2;
        lease.ticket.parent = Some(fastgate_schedule::model::Registration {
            run: fastgate_base::RunId::new("parent").expect("run"),
            seq: 1,
            ledger_root: None,
        });
        let after_child = readings_after_reclaim(&lease, sample(1_000));
        assert_eq!(
            after_child[0].boot_ms, 1_000,
            "a child lease leaves stored readings intact"
        );
    }

    /// A run on all eight processors ends, and the next one is admitted five seconds after the last
    /// reading. What the first did since then is no outside work, so the second gets every thread,
    /// though the load average still carries the first.
    #[test]
    fn a_run_admitted_right_after_another_ended_gets_its_full_grant() {
        use fastgate_schedule::schedule::Verdict;

        let ended = super::super::super::entries::tests::lease("ended", 8, 256 << 20);
        let mut ring = Ring {
            readings: readings_after_reclaim(&ended, sample_at(1_000, 0, 10_000)),
            ..Ring::default()
        };
        // Three of the eight were busy on average since that reading.
        let first = sample_at(6_000, 1_500, 14_000);
        let later = sample_at(6_250, 1_500, 14_200);
        let ((busy, window), _, _) = measured_from(&mut ring, 7.4, Some(1), vec![first, later]);
        let verdict = schedule_with((8, 0), &[], true, busy, window, 7.4, 6_250);
        assert!(
            matches!(verdict, Verdict::Granted { threads: 8, .. }),
            "{busy} busy: {verdict:?}"
        );
    }

    #[test]
    fn a_stored_baseline_older_than_min_ms_measures_without_sleeping() {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        let boot = crate::store::boot_id().expect("boot");
        let mut ticks = machine::cpu_ticks().expect("ticks");
        ticks.total = ticks.total.saturating_sub(100);
        ticks.busy = ticks.busy.saturating_sub(25);
        let now_ms = crate::clock::boot_ms();
        let older = Reading {
            since_ms: None,
            boot_ms: now_ms.saturating_sub(500),
            ticks,
            before: BTreeMap::new(),
            after: BTreeMap::new(),
            allowed: Vec::new(),
            own_us: None,
        };
        let ring = Ring {
            format: fastgate_schedule::model::FORMAT,
            readings: vec![older],
            boot_id: boot.to_owned(),
        };
        store.write_ring(&ring, None).expect("seed");
        let before = pauses();
        let (_, window) = store
            .sample_cpu(&[], &admission, &mut [], 0.0, None)
            .expect("sample");
        assert_eq!(pauses(), before, "delta from stored reading must not sleep");
        assert!(window.is_some_and(|w| w >= MIN_MS), "{window:?}");
    }

    /// A reader such as `fastgate queue` reads the stored ring as it is: on a stale ring and a
    /// load that would lower a grant, it takes one reading and no window, because it holds the
    /// admission lock while it reads and only admission waits for one. Its reading is kept for
    /// the next look.
    #[test]
    fn a_queue_read_takes_no_wait_on_a_stale_ring() {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        let boot = crate::store::boot_id().expect("boot");
        let stale = Reading {
            since_ms: None,
            boot_ms: crate::clock::boot_ms().saturating_sub(KEEP_MS + 16_000),
            ticks: machine::cpu_ticks().expect("ticks"),
            before: BTreeMap::new(),
            after: BTreeMap::new(),
            allowed: Vec::new(),
            own_us: None,
        };
        let ring = Ring {
            format: fastgate_schedule::model::FORMAT,
            readings: vec![stale],
            boot_id: boot.to_owned(),
        };
        store.write_ring(&ring, None).expect("seed");
        let looked_at = crate::clock::boot_ms();
        let before = pauses();
        store
            .look_cpu(&[], &admission, &mut [], 1_000_000.0, None)
            .expect("look");
        assert_eq!(pauses(), before, "a reader waited");
        let kept = parse_ring(store.read_stored().as_deref(), boot);
        assert!(
            kept.readings.iter().any(|r| r.boot_ms >= looked_at),
            "{kept:?}"
        );
    }

    #[test]
    fn looks_closer_together_than_the_spacing_do_not_rewrite_the_file() {
        let temp = tempfile::tempdir().expect("temp");
        let store = Store::at(&temp.path().join("queue")).expect("store");
        let admission = store.admission().expect("admission");
        store
            .sample_cpu(&[], &admission, &mut [], 0.0, None)
            .expect("first look");
        let boot = crate::store::boot_id().expect("boot");
        let kept = parse_ring(store.read_stored().as_deref(), boot);
        assert!(!kept.readings.is_empty(), "the next look can use them");
        let before = writes();
        let started = std::time::Instant::now();
        let looks = 20;
        for _ in 0..looks {
            store
                .sample_cpu(&[], &admission, &mut [], 0.0, None)
                .expect("look");
        }
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let written = u64::try_from(writes() - before).expect("small");
        assert!(
            written <= 1 + elapsed / EVERY_MS,
            "{written} writes in {looks} looks over {elapsed} ms"
        );
    }
}

#[test]
fn allowed_cores_of_equal_width_cannot_mix_samples() {
    let mut ring = Ring::default();
    let mut first = at(1_000, 0, 0);
    first.allowed = vec![0, 1];
    let mut other = at(1_001, 80, 100);
    other.allowed = vec![2, 3];
    assert_eq!(host_threads(&first, &other), None);
    keep(&mut ring, first);
    keep(&mut ring, other);
    assert_eq!(pick(&ring.readings, 1_500, &[0, 1]).unwrap().boot_ms, 1_000);
    assert_eq!(pick(&ring.readings, 1_500, &[2, 3]).unwrap().boot_ms, 1_001);
    assert!(pick(&ring.readings, 1_500, &[]).is_none());
}

#[test]
fn a_private_window_restores_only_fresh_readings_for_other_runs() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let admission = store.admission().unwrap();
    let mut leases = [held(4, 2_000, false)];
    let counters = fake::Counters {
        cpus: 8,
        busy: 1,
        runs: [("peer", 1)].into(),
    };
    counters.clone().set();
    store.seed_windows(&counters, &[KEEP_MS + 2_000, 4_000, 500], &leases);
    let boot = crate::store::boot_id().unwrap();
    let ring = || parse_ring(store.read_stored().as_deref(), boot);
    let old = ring().readings;
    let (_, window) = store
        .sample_own_window(&[], &admission, &mut leases, 0.0, None)
        .unwrap();
    assert!(window.unwrap() < 2_000);
    let after = ring();
    assert_eq!(after.readings[0].boot_ms, old[1].boot_ms);
    assert_eq!(after.readings[1].boot_ms, old[2].boot_ms);
}
