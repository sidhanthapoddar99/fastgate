//! What stopped, red and passing runs teach the next ask.

use super::*;
use crate::history::{KEEP, Measured};
use crate::launch::{Ended, Finished};
use crate::store::Store;
use fastgate_schedule::model::Class;

const GIB: u64 = 1 << 30;

/// A run that exited `code`, with `used` bytes sampled and `peak` as the kernel's own peak.
fn exited(code: i32, used: u64, peak: u64) -> Finished {
    Finished {
        ended: Ended::Exited(crate::machine::procs::status_from_code(code)),
        wall_ms: 5,
        measured: Some(Measured {
            at_ms: 0,
            peak: used,
            cpu_usec: None,
            wall_ms: 5,
        }),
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
    }
}

fn whole(code: i32, used: u64, peak: u64) -> MeasuredRun {
    MeasuredRun::judged(&exited(code, used, peak), code).expect("a measured run")
}

struct Fixture {
    store: Store,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        Self {
            store: Store::at(dir.path()).expect("store"),
            _dir: dir,
        }
    }

    fn history(&self) -> WorkloadHistory {
        self.store
            .workload_history("p", "t", Class::Suite)
            .expect("history")
    }
}

/// What the next run waits for, and what it is worth giving.
fn asks(fixture: &Fixture) -> (u64, u64) {
    let history = fixture.history();
    (history.needs().unwrap(), history.wants().unwrap())
}

#[test]
fn a_stopped_run_wants_twice_its_cap_and_leaves_the_usual_time_alone() {
    let fixture = Fixture::new();
    fixture
        .history()
        .record_whole(whole(0, GIB, GIB), Some(4))
        .unwrap();
    fixture.history().stopped(4 * GIB, false, None).unwrap();
    assert_eq!(asks(&fixture), (4 * GIB, 8 * GIB));
    assert_eq!(fixture.history().usual_ms(), Some(5));
    // A later stop at a smaller cap, such as on a busy machine, teaches nothing new.
    fixture.history().stopped(2 * GIB, false, None).unwrap();
    assert_eq!(asks(&fixture), (4 * GIB, 8 * GIB));
}

#[test]
fn a_run_with_failed_tests_counts_as_any_other() {
    let fixture = Fixture::new();
    fixture
        .history()
        .record_whole(whole(1, 6 * GIB, 7 * GIB), Some(4))
        .unwrap();
    assert_eq!(fixture.history().needs(), Some(15 * GIB / 2));
    assert!(MeasuredRun::judged(&exited(3, GIB, GIB), 1).is_none());
}

/// File cache fills any cap, so it may not raise the ask.
#[test]
fn file_cache_never_raises_the_ask() {
    let fixture = Fixture::new();
    fixture
        .history()
        .record_whole(whole(0, GIB, 20 * GIB), Some(4))
        .unwrap();
    assert_eq!(fixture.history().needs(), Some(5 * GIB / 4));
}

#[test]
fn a_stop_ends_once_a_whole_run_shows_what_the_workload_needs() {
    for (used, peak, needs, wants) in [
        (GIB, 3 * GIB, 5 * GIB / 4, 5 * GIB / 4),
        (6 * GIB, 9 * GIB, 15 * GIB / 2, 15 * GIB / 2),
        // Between the two, a burst that no sample saw looks like file cache.
        (GIB, 6 * GIB, 4 * GIB, 8 * GIB),
    ] {
        let fixture = Fixture::new();
        fixture.history().stopped(4 * GIB, false, None).unwrap();
        fixture
            .history()
            .record_whole(whole(0, used, peak), Some(4))
            .unwrap();
        assert_eq!(asks(&fixture), (needs, wants), "{used} {peak}");
    }
}

#[test]
fn a_run_that_reused_passes_never_ends_a_stop() {
    let fixture = Fixture::new();
    fixture.history().stopped(4 * GIB, false, None).unwrap();
    for _ in 0..=KEEP {
        fixture
            .history()
            .record_pass(whole(0, GIB / 8, GIB / 8))
            .unwrap();
    }
    assert_eq!(asks(&fixture), (4 * GIB, 8 * GIB));
}

/// A gate that runs in the place of a stopped one does only what that one left.
#[test]
fn a_run_past_a_stop_counts_only_when_it_used_more_than_the_cap() {
    let fixture = Fixture::new();
    let past = |used| {
        let history = fixture.history();
        history.record_past_stop(whole(0, used, used)).unwrap();
        fixture.history().observed()
    };
    assert_eq!(past(8 * GIB), None, "no run was stopped");
    fixture.history().stopped(4 * GIB, false, None).unwrap();
    assert_eq!(past(3 * GIB), None, "it had less to do");
    assert_eq!(asks(&fixture), (4 * GIB, 8 * GIB));
    assert_eq!(past(6 * GIB), Some(6 * GIB));
    // The stop stays, because this run was not a whole one.
    assert_eq!(asks(&fixture), (15 * GIB / 2, 8 * GIB));
    assert!(fixture.history().was_stopped());
}

#[test]
fn only_a_stop_at_its_own_cap_says_the_run_needs_more() {
    let stopped = |why: &str, hard_memory_limit| Finished {
        ended: Ended::Retired(why.into()),
        hard_memory_limit,
        ..exited(0, GIB, GIB)
    };
    assert!(stopped("an allocation hit the run's hard memory cap", true).stopped_at_cap());
    assert!(stopped(&crate::launch::budget_kill((2, 1)), false).stopped_at_cap());
    let stalled = format!("{} memory pressure", crate::launch::STALLED_AT_LIMIT);
    assert!(stopped(&stalled, false).stopped_at_cap());
    assert!(!stopped("run memory pressure stayed above 40%", false).stopped_at_cap());
    assert!(!stopped("machine memory low", false).stopped_at_cap());
    let mut passed = exited(0, GIB, GIB);
    passed.hard_memory_limit = true;
    assert!(!passed.stopped_at_cap(), "a run that ended was not stopped");
}

#[test]
fn the_pace_has_the_threads_of_the_busiest_run_and_the_time_of_the_last() {
    let fixture = Fixture::new();
    assert_eq!(fixture.history().pace(), None, "nothing has measured it");
    // A cold build, one without a CPU count, one that idled, one on a single thread, and one that
    // does not say on how many it ran.
    for (wall_ms, cpu_usec, width, expected) in [
        (200_000, Some(800_000_000), Some(8), 200_000),
        (5_000, None, Some(8), 5_000),
        (30_000, Some(60_000_000), Some(8), 30_000),
        (90_000, Some(60_000_000), Some(1), 22_500),
        (40_000, Some(60_000_000), None, 40_000),
    ] {
        let mut finished = exited(0, GIB, GIB);
        let measured = finished.measured.as_mut().expect("sampled");
        (measured.wall_ms, measured.cpu_usec) = (wall_ms, cpu_usec);
        let mut run = MeasuredRun::exited(&finished).expect("a measured run");
        if let Some(width) = width {
            run = run.started_on(width);
        }
        fixture.history().record_pass(run).expect("recorded");
        let pace = fixture.history().pace().expect("measured");
        assert_eq!((pace.wall_ms, pace.millithreads), (expected, 4_000));
    }
}

/// What a run may borrow threads on: the use of each thread of a fresh run, the largest of the
/// recent ones, and nothing after a stop until a complete run shows what the workload needs.
#[test]
fn only_fresh_runs_that_fitted_say_what_a_thread_uses() {
    let fixture = Fixture::new();
    let each = || fixture.history().each_thread();
    assert_eq!(each(), None, "nothing ran");
    let reused = whole(0, GIB, GIB);
    fixture.history().record_pass(reused).unwrap();
    assert_eq!(each(), None, "it did not do all of its work");
    for (threads, used) in [(2, GIB), (4, GIB)] {
        let fresh = whole(0, used, 3 * GIB);
        fixture
            .history()
            .record_whole(fresh, Some(threads))
            .unwrap();
    }
    assert_eq!(each(), Some(with_headroom(GIB) / 2));
    let narrower = whole(0, 8 * GIB, 8 * GIB);
    fixture.history().record_whole(narrower, None).unwrap();
    assert_eq!(
        each(),
        Some(with_headroom(GIB) / 2),
        "its width is not known"
    );
    fixture.history().stopped(4 * GIB, false, None).unwrap();
    assert_eq!(each(), None, "it needed more than it had");
    let fits = whole(0, 2 * GIB, 3 * GIB);
    fixture.history().record_whole(fits, Some(4)).unwrap();
    assert_eq!(each(), Some(with_headroom(GIB) / 2));
}

/// Targets of unknown size can fit side by side on the granted threads and not on more. The run
/// after such a stop is narrow and passes, which must not send the next one into the same stop.
#[test]
fn a_workload_stopped_while_it_borrowed_never_borrows_again() {
    let fixture = Fixture::new();
    let narrow = || {
        let fits = whole(0, 8 * GIB, 8 * GIB);
        fixture.history().record_whole(fits, Some(6)).unwrap();
        fixture.history().each_thread()
    };
    assert_eq!(narrow(), Some(with_headroom(8 * GIB).div_ceil(6)));
    fixture.history().stopped(14 * GIB, false, None).unwrap();
    narrow();
    assert!(!fixture.history().stopped_on_loan(), "a stop on its grant");
    fixture.history().stopped(14 * GIB, true, None).unwrap();
    for _ in 0..=KEEP {
        narrow();
        assert!(fixture.history().stopped_on_loan());
    }
    assert_eq!(asks(&fixture), (10 * GIB, 10 * GIB), "the ask is as ever");
}

/// A run that ends a stop without a number of its own, such as one that Go's cache answered in
/// part, must not bring back the numbers from before the stop.
#[test]
fn what_threads_used_before_a_stop_never_counts_again() {
    let fixture = Fixture::new();
    let small = || whole(0, GIB, GIB);
    fixture.history().record_whole(small(), Some(4)).unwrap();
    fixture.history().stopped(4 * GIB, false, None).unwrap();
    fixture.history().record_whole(small(), None).unwrap();
    assert_eq!(fixture.history().each_thread(), None);
    fixture.history().record_whole(small(), Some(4)).unwrap();
    assert_eq!(
        fixture.history().each_thread(),
        Some(with_headroom(GIB) / 4)
    );
}

#[test]
fn a_recipe_retry_needs_a_real_stop_or_a_proved_overrun() {
    use crate::launch::TempUsage;
    let mut end = exited(1, 1, 1);
    end.temp = TempUsage::from_line("0 0 - 10 10 used");
    assert!(end.temp.is_some());
    assert!(!end.retry_recipe_on_disk(), "a tool failure must stand");
    end.ended = Ended::Retired("memory".into());
    end.hard_memory_limit = true;
    assert!(end.retry_recipe_on_disk());
    end.temp = TempUsage::from_line("0 0 - 10 10 none");
    assert!(!end.retry_recipe_on_disk());
    end.hard_memory_limit = false;
    end.temp = TempUsage::from_line("0 0 - 10 10 over");
    assert!(end.retry_recipe_on_disk());
    end.ended = Ended::Cancelled(None);
    assert!(!end.retry_recipe_on_disk());
}
