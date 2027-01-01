use super::super::tests::{fixture_lease, sample_at, schedule_with};
use super::super::{Ring, measure_from, measure_with};
use super::*;
use fastgate_schedule::schedule::Verdict;

/// A reading at `ms` on eight processors, after `busy` ms of work on the machine since boot, of
/// which this process and its children did `own` ms.
fn moment(ms: u64, busy: u64, own: u64) -> Reading {
    Reading {
        own_us: Some(own * 1_000),
        ..sample_at(ms, busy / 10, ms * 8 / 10)
    }
}

fn live(run: &str, threads: u32) -> Live {
    Live {
        lease: fixture_lease(run, threads),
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
    }
}

fn ring_of(reading: Reading) -> Ring {
    Ring {
        readings: vec![reading],
        ..Ring::default()
    }
}

/// What an admission measured, and how long it waited in each go.
struct Admitted {
    busy: f64,
    window: Option<u64>,
    waits: Vec<u64>,
}

impl Admitted {
    /// The threads a run that asks for all eight gets, on a machine whose load average still says
    /// that all eight were busy.
    fn threads(&self) -> u32 {
        match schedule_with((8, 0), &[], true, self.busy, self.window, 7.4, 10_000) {
            Verdict::Granted { threads, .. } => threads,
            other => panic!("{other:?}"),
        }
    }
}

fn admit(ring: &mut Ring, start: Option<&Reading>, now: Vec<Reading>) -> Admitted {
    admit_beside(ring, &mut [], start, now)
}

fn admit_beside(
    ring: &mut Ring,
    leases: &mut [Live],
    start: Option<&Reading>,
    now: Vec<Reading>,
) -> Admitted {
    let mut now = now.into_iter();
    let mut waits = Vec::new();
    let mut read = |_: &[Live]| Ok((now.next().expect("a reading"), Some(1)));
    let mut wait = |time: Duration| waits.push(u64::try_from(time.as_millis()).expect("ms"));
    let machine = (16.0, Some((8, 0)));
    let (busy, window) =
        measure_from(ring, leases, machine, start, &mut read, &mut wait).expect("measured");
    assert!(now.next().is_none(), "every reading was taken");
    Admitted {
        busy,
        window,
        waits,
    }
}

/// The run before it ended just as this command started. The command's own start kept two threads
/// busy, and nothing else worked, so it starts at once on every thread.
#[test]
fn a_run_right_after_another_waits_for_nothing_and_gets_every_thread() {
    let start = moment(5_000, 30_000, 4);
    let grant = moment(5_085, 30_190, 184);
    let admitted = admit(&mut Ring::default(), Some(&start), vec![grant]);
    assert_eq!((admitted.threads(), admitted.waits), (8, vec![]));
}

/// A command that reaches the queue too soon waits for the rest of the short window only.
#[test]
fn a_quick_start_waits_only_for_the_rest_of_the_short_window() {
    let start = moment(5_000, 30_000, 4);
    let readings = vec![moment(5_030, 30_030, 34), moment(5_081, 30_030, 34)];
    let admitted = admit(&mut Ring::default(), Some(&start), readings);
    assert_eq!((admitted.threads(), admitted.waits), (8, vec![51]));
}

/// A run that waited minutes for another one has that run in the time since its start. It looks at
/// the last moments before its grant only, with no work of its own in them.
#[test]
fn a_run_that_waited_for_another_looks_only_at_the_last_moments() {
    let start = moment(5_000, 30_000, 4);
    let readings = vec![
        moment(185_000, 1_470_000, 200),
        moment(185_081, 1_470_000, 200),
    ];
    let admitted = admit(&mut Ring::default(), Some(&start), readings);
    assert_eq!((admitted.threads(), admitted.waits), (8, vec![81]));
    // After seconds of quiet, a burst that has just begun hides in the average.
    let late = moment(9_000, 30_900, 4);
    assert_eq!(quiet(&start, &late, Some(4), Some(&start), 0), None);
    assert!(quiet(&start, &late, Some(1), Some(&start), 0).is_some());
}

/// After a slow start of nearly a second, four threads that began 50 ms ago are a small average. The
/// count of running threads shows them.
#[test]
fn a_burst_at_the_end_of_a_slow_start_is_no_idle_machine() {
    let start = moment(5_000, 30_000, 4);
    let grant = moment(5_950, 30_200, 4);
    assert_eq!(quiet(&start, &grant, Some(5), Some(&start), 0), None);
    assert!(quiet(&start, &grant, Some(1), Some(&start), 0).is_some());
}

/// A child's own child worked before a later reading, and its CPU time shows up only when it ends.
/// That work is not taken off a window that begins at the later reading, so the four threads busy
/// outside still lower the grant.
#[test]
fn work_done_before_a_later_window_is_not_taken_off_it() {
    let start = moment(5_000, 30_000, 4);
    let at = |ms: u64, own: u64| moment(ms, 30_180 + (ms - 5_000) * 4, own);
    let readings = vec![at(5_085, 184), at(5_166, 584), at(5_335, 1_184)];
    let admitted = admit(&mut Ring::default(), Some(&start), readings);
    assert_eq!((admitted.threads(), admitted.window), (4, Some(250)));
}

/// A run that asks for more threads while it works holds a lease, whose counter already measures its
/// work. Four threads busy outside stay visible beside its own four.
#[test]
fn a_run_that_holds_a_lease_takes_its_work_off_once() {
    let mut own = live("own", 4);
    own.lease.ticket.who.pid = std::process::id();
    let mut ring = ring_of(sample_at(4_800, 3_000, 3_840));
    let start = moment(5_000, 30_000, 4);
    // Eight threads busy for four seconds, half of them this process's children.
    let now = moment(8_800, 62_000, 15_204);
    let leases = std::slice::from_mut(&mut own);
    let admitted = admit_beside(&mut ring, leases, Some(&start), vec![now]);
    assert!((admitted.busy - 8.0).abs() < 1e-9, "{}", admitted.busy);
}

/// Counters that did not run on from one reading to the next show no idle machine, however much this
/// process used.
#[test]
fn counters_that_jumped_show_no_idle_machine() {
    let start = moment(5_000, 30_000, 0);
    let back = moment(5_100, 29_000, 800);
    assert_eq!(quiet(&start, &back, Some(1), Some(&start), 0), None);
    let mut ring = ring_of(sample_at(4_800, 3_000, 3_840));
    let grant = moment(5_100, 29_000, 800);
    let (busy, window) = measure_with(&mut ring, grant, &mut [], 7.4, Some(1), None, Some(&start));
    assert_eq!((busy, window), (8.0, None));
}

/// Two commands start together. The start of the other one looks like work outside fastgate, but it
/// costs this one a short wait and no thread.
#[test]
fn another_commands_start_costs_no_thread() {
    let start = moment(5_000, 30_000, 4);
    let readings = vec![
        moment(5_085, 30_360, 184),
        moment(5_166, 30_400, 184),
        moment(5_336, 30_400, 184),
    ];
    let admitted = admit(&mut Ring::default(), Some(&start), readings);
    assert_eq!(admitted.threads(), 8);
    assert_eq!(admitted.waits, [81, 169]);
}

/// So does the end of another run after this command had started.
#[test]
fn a_run_that_ended_after_the_start_costs_no_thread() {
    let start = moment(5_000, 30_000, 4);
    let readings = vec![moment(5_085, 30_500, 184), moment(5_166, 30_500, 184)];
    let admitted = admit(&mut Ring::default(), Some(&start), readings);
    assert_eq!((admitted.threads(), admitted.waits), (8, vec![81]));
}

/// A program outside fastgate takes as many threads from the grant as it keeps busy, and only a
/// whole window decides that.
#[test]
fn a_program_that_keeps_threads_busy_lowers_the_grant_by_as_many() {
    for busy in [1, 2, 4] {
        let start = moment(5_000, 30_000, 4);
        let at = |ms: u64| moment(ms, 30_180 + (ms - 5_000) * busy, 184);
        let readings = vec![at(5_085), at(5_166), at(5_335)];
        let admitted = admit(&mut Ring::default(), Some(&start), readings);
        assert_eq!(u64::from(admitted.threads()), 8 - busy);
        assert_eq!(admitted.window, Some(250));
    }
}

/// Beside a run that holds threads, only a whole window can tell its work from other work.
#[test]
fn beside_a_live_run_only_a_whole_window_counts() {
    let mut peer = live("peer", 4);
    let start = moment(5_000, 30_000, 4);
    let readings = vec![moment(5_085, 30_180, 184), moment(5_335, 30_180, 184)];
    let leases = std::slice::from_mut(&mut peer);
    let admitted = admit_beside(&mut Ring::default(), leases, Some(&start), readings);
    assert_eq!((admitted.window, admitted.waits), (Some(250), vec![250]));
}

/// A reading stored before the command started holds the command's own start, which is no work
/// outside fastgate.
#[test]
fn a_commands_own_start_is_no_outside_work_in_a_stored_window() {
    let mut ring = ring_of(sample_at(4_800, 3_000, 3_840));
    let start = moment(5_000, 30_000, 4);
    let grant = moment(5_085, 30_180, 184);
    let admitted = admit(&mut ring, Some(&start), vec![grant.clone()]);
    assert_eq!((admitted.threads(), admitted.window), (8, Some(285)));
    // A command that started before that reading may have done its work before it, so nothing is
    // taken off.
    let mut ring = ring_of(sample_at(4_800, 3_000, 3_840));
    let early = moment(4_700, 30_000, 4);
    let (busy, _) = measure_with(&mut ring, grant, &mut [], 7.4, Some(1), None, Some(&early));
    assert!((busy - 180.0 / 285.0).abs() < 0.05, "{busy}");
}

/// A platform that cannot tell what this process used reads no start, so there an admission waits for
/// the whole window.
#[test]
fn a_command_without_a_start_reading_waits_for_the_whole_window() {
    let readings = vec![
        sample_at(5_085, 3_000, 4_068),
        sample_at(5_335, 3_000, 4_268),
    ];
    let admitted = admit(&mut Ring::default(), None, readings);
    assert_eq!((admitted.threads(), admitted.waits), (8, vec![250]));
}

/// A whole command start measures one outside thread and two are running now. Both fit
/// in the reserve. A burst beyond it or a live peer still needs a whole window.
#[test]
fn only_a_lone_start_whose_outside_work_fits_the_reserve_can_skip_the_window() {
    let start = moment(5_000, 30_000, 4);
    for (age, peers, running, busy, expected) in [
        (400, false, 3, 1, 0),
        (400, false, 4, 1, 250),
        (400, false, 3, 3, 250),
        (400, true, 3, 1, 250),
        // Only the intermediate reading completes the minimum sample.
        (150, false, 3, 1, 81),
        (150, false, 4, 1, 250),
        (150, false, 3, 3, 250),
        (150, true, 3, 1, 250),
        (110, false, 3, 1, 250),
    ] {
        let mut leases: Vec<_> = peers.then(|| live("peer", 2)).into_iter().collect();
        let waited = std::cell::Cell::new(0);
        let (outside, window) = measure_from(
            &mut Ring::default(),
            &mut leases,
            (12.0, Some((6, 2))),
            Some(&start),
            &mut |_| {
                let now = 5_000 + age + waited.get();
                let reading = moment(now, 30_000 + age + (now - 5_000) * busy, 4 + age);
                Ok((reading, Some(running)))
            },
            &mut |time| waited.set(waited.get() + time.as_millis() as u64),
        )
        .unwrap();
        assert_eq!(waited.get(), expected);
        if expected < 250 {
            assert_eq!((outside, window), (2.0, None));
        }
    }
}
