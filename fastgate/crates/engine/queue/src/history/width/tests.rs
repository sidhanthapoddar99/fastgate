//! Runs of one workload, one after the other, each on the threads that the runs before it left it.

use crate::history::{Measured, MeasuredRun, WorkloadHistory};
use crate::launch::{Ended, Finished};
use crate::store::Store;
use fastgate_schedule::model::Class;

const GIB: u64 = 1 << 30;
/// The threads that a run gets when nothing narrows it.
const FULL: u32 = 24;

struct Workload {
    store: Store,
    _dir: tempfile::TempDir,
}

impl Workload {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(dir.path()).expect("store");
        Self { store, _dir: dir }
    }

    fn history(&self) -> WorkloadHistory {
        let history = self.store.workload_history("p", "t", Class::Suite);
        history.expect("history")
    }

    fn width(&self, most: u64) -> u32 {
        let fits = self.history().fits(most * GIB);
        fits.map_or(FULL, |fits| fits.threads.min(FULL))
    }

    /// Runs it where it may have `most` GiB, `services` of them beside its runner, and it needs
    /// `needs(threads)` tenths of a GiB. Gives the threads that it ran on, and whether it got through.
    fn run(&self, (most, services): (u64, u64), needs: impl Fn(u64) -> u64) -> (u32, bool) {
        let threads = self.width(most);
        let (cap, used) = ((most - services) * GIB, needs(threads.into()) * GIB / 10);
        let history = self.history();
        if used > cap {
            let all = Some((threads, most * GIB));
            history.stopped(cap, false, all).expect("recorded");
        } else {
            history
                .record_whole(measured(used), Some(threads))
                .expect("recorded");
        }
        (threads, used <= cap)
    }

    fn runs(&self, count: usize, most: u64, needs: impl Fn(u64) -> u64) -> Vec<(u32, bool)> {
        (0..count).map(|_| self.run((most, 0), &needs)).collect()
    }
}

fn measured(peak: u64) -> MeasuredRun {
    let measured = Measured {
        at_ms: 0,
        peak,
        cpu_usec: None,
        wall_ms: 5,
    };
    let finished = Finished {
        ended: Ended::Exited(crate::machine::procs::status_from_code(0)),
        wall_ms: 5,
        measured: Some(measured),
        left: 0,
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        kernel_memory_peak: Some(peak),
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
        disk_low: None,
        ledger_warning: None,
    };
    MeasuredRun::judged(&finished, 0).expect("a measured run")
}

/// A runner with 8 GiB beside a 3 GiB service, granted four threads and grown to twelve.
fn expanded(work: &Workload) -> crate::Lease {
    use crate::store::{LaunchRecord, Stage};
    use fastgate_schedule::model::{Lease, Limits, Ticket};

    let queue = crate::Queue::new(work.store.clone(), Limits::fixture(GIB));
    let mut ticket = Ticket::fixture("run", 12, 11 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.service_bytes = 3 * GIB;
    let mut launch = LaunchRecord::for_ticket(&ticket);
    launch.stage = Stage::Ended;
    launch.slice_dir = Some(work.store.root().join("runner.slice"));
    launch.external_memory = std::num::NonZeroU64::new(3 * GIB);
    launch.expanded_threads = Some(12);
    let record = Lease::fixture(ticket, 4);
    let admission = work.store.admission().unwrap();
    let file = work
        .store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    crate::Lease::held(&queue, record, file, Default::default(), GIB)
}

/// Only a confirmed expansion beside a separately funded service teaches a wider start.
#[test]
fn a_service_run_remembers_its_confirmed_growth_until_a_stop() {
    use fastgate_schedule::model::Growth;

    let work = Workload::new();
    let lease = expanded(&work);
    let sample = measured(7 * GIB).started_on(lease.threads());
    work.history()
        .record_whole(sample, lease.held_threads())
        .unwrap();
    let mut growth = Growth::default();
    work.history().service_width(&mut growth);
    assert_eq!(growth.proven, Some((12, 7 * GIB)));
    let admission = work.store.admission().unwrap();
    let mut launch = work.store.registered_launch(&lease.registration()).unwrap();
    for (borrowed, promise) in [(true, None), (false, Some(12 * GIB))] {
        (launch.borrowed, launch.promised_memory) = (borrowed, promise);
        work.store
            .write_launch(&admission, lease.run(), &launch)
            .unwrap();
        assert_eq!(lease.held_threads(), Some(4), "a loan or a promise");
    }
    work.history().stopped(8 * GIB, false, None).unwrap();
    let mut next = Growth::default();
    work.history().service_width(&mut next);
    assert_eq!(next.proven, None);
}

/// The run after a stop has half the threads. What each of them used says how many the memory holds,
/// with a quarter to spare.
#[test]
fn after_a_stop_with_all_memory_the_width_follows_what_each_thread_used() {
    // 2.5 GiB for each thread: 24 need 60 of the 48.
    let suite = Workload::new();
    let ran = suite.runs(5, 48, |threads| threads * 25);
    assert_eq!(
        ran,
        [(24, false), (12, true), (15, true), (15, true), (15, true)]
    );
    // It is lighter now, but the heavier runs still count.
    assert_eq!(suite.run((48, 0), |threads| threads * 10), (15, true));
    suite.runs(crate::history::KEEP, 48, |threads| threads * 10);
    assert_eq!(suite.width(48), FULL, "it fits, so nothing narrows it");
}

/// A run that got through is not followed by a narrower one, though it left little room.
#[test]
fn a_width_that_went_well_stays() {
    // 12 threads need 43.2 GiB of the 48, and 54 with headroom.
    let suite = Workload::new();
    let ran = suite.runs(4, 48, |threads| threads * 36);
    assert_eq!(ran, [(24, false), (12, true), (12, true), (12, true)]);
    // Under a smaller limit it would not get through.
    assert_eq!(suite.width(40), 8);
}

/// A stop never comes back by itself: each one after the first leaves fewer threads for good.
#[test]
fn a_suite_that_narrow_runs_say_too_little_about_is_not_stopped_again_and_again() {
    // Up to 18 threads it needs little, and with more of them far too much.
    let burst = |threads: u64| if threads > 18 { 600 } else { threads * 8 };
    let suite = Workload::new();
    let ran = suite.runs(60, 48, burst);
    let stops: Vec<u32> = ran
        .iter()
        .filter(|ran| !ran.1)
        .map(|(width, _)| *width)
        .collect();
    assert_eq!(stops, [24, 24, 19], "{ran:?}");
    assert_eq!(ran.last(), Some(&(15, true)));
}

/// A run on a busy machine gets few threads, and most of its memory may be that of a build. It does
/// not hold the next ones back: each run tells more than the narrower one before it.
#[test]
fn a_run_on_few_threads_does_not_hold_the_next_ones_back() {
    // 12 GiB for the build and 1.6 for each thread.
    let needs = |threads: u64| 120 + threads * 16;
    let suite = Workload::new();
    suite.run((48, 0), needs);
    let busy = measured(needs(3) * GIB / 10);
    suite.history().record_whole(busy, Some(3)).expect("kept");
    let widths: Vec<u32> = suite.runs(7, 48, needs).iter().map(|ran| ran.0).collect();
    assert_eq!(widths, [6, 10, 13, 15, 16, 16, 16]);
    let busy = measured(needs(3) * GIB / 10);
    suite.history().record_whole(busy, Some(3)).expect("kept");
    assert_eq!(suite.width(48), 16);
}

/// Nothing is known of what its threads use, so it stays at half until its limits allow more.
#[test]
fn without_a_measured_run_it_stays_at_half_until_the_limits_change() {
    let suite = Workload::new();
    suite.run((48, 0), |_| 1000);
    for _ in 0..30 {
        // A run that reused passes says nothing of a whole one.
        suite.history().record_pass(measured(GIB)).expect("kept");
        assert_eq!(suite.width(48), 12);
    }
    assert_eq!(suite.width(40), 12);
    assert_eq!(suite.width(52), 12, "hardly more than it had");
    assert_eq!(suite.width(64), FULL, "more memory comes first");
}

/// Its services keep their part when the limits change, and one thread is the least.
#[test]
fn the_change_of_the_limits_is_the_runners_alone() {
    let suite = Workload::new();
    let needs = |threads: u64| threads * 24;
    let ran = [48, 48, 48, 73].map(|most| suite.run((most, 18), needs));
    // 12 threads fit in 30 GiB, and 55 hold 18 with a quarter to spare.
    assert_eq!(ran, [(24, false), (12, true), (12, true), (18, true)]);

    let one = Workload::new();
    let ran = one.runs(6, 8, |_| 100);
    let widths: Vec<u32> = ran.iter().map(|(width, _)| *width).collect();
    assert_eq!(widths, [24, 12, 6, 3, 1, 1]);
}

#[test]
fn a_grant_alone_never_teaches_the_next_wave_and_a_stop_forgets_it() {
    let work = Workload::new();
    work.history()
        .record_whole(measured(GIB), Some(12))
        .unwrap();
    assert_eq!(work.history().case_width(), None);
    let mut sample = measured(2 * GIB);
    sample.0.cases = Some(9);
    work.history().record_whole(sample, Some(12)).unwrap();
    assert_eq!(work.history().case_width(), Some((9, 2 * GIB)));
    work.history().stopped(3 * GIB, false, None).unwrap();
    assert_eq!(work.history().case_width(), None);
    work.history()
        .record_whole(measured(GIB), Some(12))
        .unwrap();
    assert_eq!(work.history().case_width(), None);
}
