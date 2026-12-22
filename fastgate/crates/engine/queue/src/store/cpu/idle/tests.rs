use super::super::tests::{fixture_lease, sample_at, schedule_with};
use super::super::{Ring, measure_from, measure_with};
use super::*;
use fastgate_schedule::schedule::Verdict;

/// A reading at `ms` on eight processors, after `busy` ms of work on the machine since boot, of
/// which this process and its children did `own` ms.
fn moment(ms: u64, busy: u64, own: u64) -> Reading {
    Reading {
        own_us: Some((own * 1_000, own * 1_000)),
        ..sample_at(ms, busy / 10, ms * 8 / 10)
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
    assert_eq!(quiet(&start, &late, Some(4)), None);
    assert!(quiet(&start, &late, Some(1)).is_some());
}

/// After a slow start of nearly a second, four threads that began 50 ms ago are a small average. The
/// count of running threads shows them.
#[test]
fn a_burst_at_the_end_of_a_slow_start_is_no_idle_machine() {
    let start = moment(5_000, 30_000, 4);
    let grant = moment(5_950, 30_200, 4);
    assert_eq!(quiet(&start, &grant, Some(5)), None);
    assert!(quiet(&start, &grant, Some(1)).is_some());
}

/// What this process did while a reading was taken is not known to fall inside the window, so it is
/// not taken off.
#[test]
fn only_use_that_surely_falls_inside_the_window_is_taken_off() {
    let mut start = moment(5_000, 30_000, 0);
    start.own_us = Some((0, 40_000));
    let mut grant = moment(5_100, 30_100, 0);
    grant.own_us = Some((90_000, 130_000));
    let own = own_threads(&start, &grant, None).expect("known");
    assert!((own - 0.5).abs() < 1e-9, "{own}");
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
    let mut peer = Live {
        lease: fixture_lease("peer", 4),
        memory_now: None,
        cpu_threads: None,
        remaining_threads: None,
        age_ms: 5_000,
        slice: None,
    };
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

/// A platform that cannot tell what this process used waits for the whole window.
#[test]
fn a_process_that_does_not_know_its_own_use_waits_for_the_whole_window() {
    let start = sample_at(5_000, 3_000, 4_000);
    let readings = vec![
        sample_at(5_085, 3_000, 4_068),
        sample_at(5_335, 3_000, 4_268),
    ];
    let admitted = admit(&mut Ring::default(), Some(&start), readings);
    assert_eq!((admitted.threads(), admitted.waits), (8, vec![250]));
}
