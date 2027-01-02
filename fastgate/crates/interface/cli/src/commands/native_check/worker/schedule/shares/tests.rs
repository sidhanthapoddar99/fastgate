use super::*;
use fastgate_base::sync::lock;
use fastgate_lint::tools::takes;
use fastgate_workspace::check::Tool;
use std::sync::{Barrier, Mutex};

const GIB: u64 = 1 << 30;

fn need(tool: Tool, folder: &str) -> Need {
    Need {
        takes: takes(tool),
        folder: (!folder.is_empty()).then(|| PathBuf::from(folder)),
    }
}

fn shared(threads: u32, gib: u64) -> Shared {
    Shared {
        threads,
        memory: gib * GIB,
        apart: true,
        low: true,
    }
}

/// The checks that start at once on a free run, in the order in which they start.
fn starts(needs: &[Need], shared: Shared) -> Vec<(usize, Share)> {
    let mut rows = Rows::new((0..needs.len()).collect(), needs, shared);
    std::iter::from_fn(|| rows.start()).collect()
}

fn on(threads: u32) -> Share {
    let yields = false;
    Share {
        threads,
        yields,
        pipe: None,
    }
}

fn low(threads: u32) -> Share {
    let yields = true;
    Share {
        threads,
        yields,
        pipe: None,
    }
}

#[test]
fn type_checkers_run_side_by_side_on_their_shares() {
    let three = [
        need(Tool::Tsc, ""),
        need(Tool::Tsc, ""),
        need(Tool::Tsc, ""),
    ];
    let started = starts(&three, shared(8, 32));
    assert_eq!(started, [(0, on(4)), (1, on(4))], "the third waits");
    let started = starts(&three[..2], shared(16, 32));
    assert_eq!(started, [(0, on(8)), (1, on(8))], "nobody else wants them");
    let started = starts(&three[..1], shared(16, 32));
    assert_eq!(started, [(0, on(16))], "one alone has the whole width");
}

#[test]
fn a_serial_check_leaves_the_other_threads_to_the_next_ones() {
    let checks = [
        need(Tool::Mypy, ""),
        need(Tool::Mypy, ""),
        need(Tool::Tsc, ""),
    ];
    let started = starts(&checks, shared(8, 32));
    assert_eq!(started, [(0, on(1)), (1, on(1)), (2, on(6))]);
}

#[test]
fn a_check_waits_for_half_of_its_share_and_no_shorter_one_passes_it() {
    let checks = [
        need(Tool::Tsc, ""),
        need(Tool::Ruff, ""),
        need(Tool::Mypy, ""),
    ];
    let started = starts(&checks, shared(6, 32));
    assert_eq!(started, [(0, on(4))], "two of six threads are free");
}

#[test]
fn checks_run_side_by_side_only_as_far_as_the_memory_holds_them() {
    let two = [need(Tool::Tsc, ""), need(Tool::Mypy, "")];
    assert_eq!(starts(&two, shared(8, 8)).len(), 2);
    assert_eq!(starts(&two, shared(8, 7)).len(), 1);
    // One that wants more than the run has still starts, and takes it all.
    assert_eq!(starts(&two, shared(8, 1)), [(0, on(4))]);
    assert_eq!(starts(&two, shared(8, 0)), [(0, on(4))]);
}

#[test]
fn only_one_build_can_start_in_a_folder() {
    let mut needs = [need(Tool::Clippy, "a"), need(Tool::Clippy, "a")];
    for item in &mut needs {
        item.takes.threads = 4;
    }
    let rows = Rows::new(vec![0, 1], &needs, shared(8, 32));
    assert_eq!(rows.wanted(), 4);
}

/// A waiting build cannot use more threads until the one writing its folder retires.
#[test]
fn a_busy_build_folder_does_not_ask_for_growth() {
    let needs = [need(Tool::Clippy, "a"), need(Tool::Clippy, "a")];
    let mut rows = Rows::new(vec![0, 1], &needs, shared(4, 32));
    assert_eq!(rows.start(), Some((0, on(4))));
    assert_eq!(rows.wanted(), 4);
    rows.ended(0, false);
    assert!(rows.wanted() > 4);
}

#[test]
fn a_second_build_gets_the_jobs_left_by_the_first_and_by_one_large_crate() {
    let two = [need(Tool::Clippy, "a"), need(Tool::Clippy, "b")];
    let jobs = |threads, gib| {
        let started = starts(&two, shared(threads, gib));
        assert_eq!(started[0], (0, on(threads)), "the first has every thread");
        started.get(1).map(|(_, share)| share.clone())
    };
    assert_eq!(
        jobs(6, 12),
        Some(low(4)),
        "what a gate gets for six threads"
    );
    assert_eq!(jobs(6, 24), Some(low(6)), "never wider than the first");
    assert_eq!(jobs(1, 4), Some(low(1)));
    assert_eq!(
        jobs(6, 8),
        None,
        "the first and the large crate take it all"
    );
    assert_eq!(jobs(1, 1), None);
}

#[test]
fn a_build_runs_on_what_the_other_checks_leave_idle() {
    let checks = [need(Tool::Clippy, "a"), need(Tool::Ruff, "")];
    let started = starts(&checks, shared(8, 16));
    assert_eq!(started, [(1, on(8)), (0, low(8))]);
    // A build that would get fewer compilers than its width for its whole time waits instead.
    let started = starts(&checks, shared(8, 8));
    assert_eq!(started, [(1, on(8))]);
    let no_priority = Shared {
        low: false,
        ..shared(8, 16)
    };
    assert_eq!(starts(&checks, no_priority), [(1, on(8))]);
}

#[test]
fn builds_of_one_folder_and_of_an_unknown_one_never_run_side_by_side() {
    for [one, other] in [["a", "a"], ["", ""], ["a", ""]] {
        let two = [need(Tool::Clippy, one), need(Tool::Clippy, other)];
        assert_eq!(
            starts(&two, shared(4, 32)),
            [(0, on(4))],
            "{one:?} {other:?}"
        );
    }
    // The next one that builds elsewhere goes first.
    let three = ["a", "a", "b"].map(|folder| need(Tool::Clippy, folder));
    let started = starts(&three, shared(4, 32));
    assert_eq!(started, [(0, on(4)), (2, low(4))]);
}

#[test]
fn a_run_that_cannot_tell_processes_apart_runs_one_check_at_a_time_in_order() {
    let checks = [
        need(Tool::Mypy, ""),
        need(Tool::Ruff, ""),
        need(Tool::Tsc, ""),
    ];
    let shared = Shared {
        apart: false,
        ..shared(8, 32)
    };
    let (alone, seen) = (Mutex::new(()), Mutex::new(Vec::new()));
    run(vec![1, 2, 0], &checks, shared, None, |unit, _| {
        let _alone = alone.try_lock().expect("nothing runs beside it");
        lock(&seen).push(unit);
    });
    assert_eq!(seen.into_inner().unwrap(), [1, 2, 0]);
}

#[test]
fn each_check_runs_once_and_two_are_there_at_the_same_time() {
    let checks = [Tool::Mypy, Tool::Mypy, Tool::Ruff, Tool::Tsc].map(|tool| need(tool, ""));
    let (both, seen) = (Barrier::new(2), Mutex::new(Vec::new()));
    run(vec![0, 1, 2, 3], &checks, shared(2, 32), None, |unit, _| {
        if unit < 2 {
            both.wait();
        }
        lock(&seen).push(unit);
    });
    let mut seen = seen.into_inner().unwrap();
    seen.sort_unstable();
    assert_eq!(seen, [0, 1, 2, 3]);
}

#[test]
fn after_a_panic_nothing_starts_and_the_fault_reaches_the_caller() {
    let checks = [Tool::Mypy, Tool::Mypy, Tool::Mypy].map(|tool| need(tool, ""));
    let (both, seen) = (Barrier::new(2), Mutex::new(Vec::new()));
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(vec![0, 1, 2], &checks, shared(2, 32), None, |unit, _| {
            lock(&seen).push(unit);
            both.wait();
            panic!("a fault in a check");
        });
    }));
    assert!(ran.is_err(), "the fault reaches the caller");
    let mut seen = seen.into_inner().unwrap();
    seen.sort_unstable();
    assert_eq!(seen, [0, 1], "the third never starts");
}

/// Only a run in a slice of its own keeps its containers outside its limit.
#[cfg(all(test, target_os = "linux"))]
mod beside_containers {
    use super::*;
    use fastgate_queue::{Probe, Queue, Store};
    use fastgate_schedule::{Limits, Machine, Request, Wait};

    const CASE: &str = "commands::native_check::worker::schedule::shares::tests::\
        beside_containers::a_second_build_takes_nothing_of_what_a_gate_keeps_for_its_containers";

    #[test]
    fn a_second_build_takes_nothing_of_what_a_gate_keeps_for_its_containers() {
        let dir = tempfile::tempdir().unwrap();
        if !Store::uses_private_fixture() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CASE, "--nocapture"])
                .env(fastgate_base::env::PRIVATE_QUEUE_ENV, dir.path())
                .status();
            assert!(status.unwrap().success());
            return;
        }
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::test_defaults());
        queue.probe = Probe::Fixed(Machine::fixed(8, 32 * GIB, 32 * GIB));
        queue.cgroups.clear();
        assert!(queue.enclosing_for_run(false).unwrap().is_none());
        let gate = Request::fixture("gate", 6, 97 * GIB / 4);
        let mut lease = queue.admit(gate, Wait::No, &mut |_| {}).unwrap();
        let two = [need(Tool::Clippy, "a"), need(Tool::Clippy, "b")];
        let second =
            |lease: &fastgate_queue::Lease| starts(&two, Shared::of(lease, true, true)).remove(1);
        assert_eq!(second(&lease), (1, low(6)), "a gate without containers");
        lease.reserve_copies(12 * GIB).unwrap();
        // 12.25 GiB hold the six jobs of the first build, one large crate and four more jobs.
        assert_eq!(second(&lease), (1, low(4)));
        lease.release().unwrap();
    }

    #[test]
    fn a_live_checker_follows_its_grant_within_the_memory_left_by_another_checker() {
        let checks = [need(Tool::Clippy, "a"), need(Tool::Ruff, "")];
        let mut rows = Rows::new(vec![0, 1], &checks, shared(2, 9));
        assert_eq!(rows.start(), Some((1, on(2))));
        let (unit, mut share) = rows.start().unwrap();
        rows.connect(unit, &mut share);
        assert!(share.pipe.is_some());
        rows.set_width(12);
        assert_eq!(rows.held(), 6, "one checker and the large crate stay paid");
        rows.ended(1, false);
        rows.set_width(12);
        assert_eq!(rows.held(), 7);
        rows.set_width(1);
        assert_eq!(rows.held(), 1);
        rows.ended(unit, false);
        assert_eq!(rows.held(), 0);
    }
}

#[test]
fn a_yielding_build_still_needs_its_jobs_after_the_other_check_ends() {
    let checks = [need(Tool::Clippy, "a"), need(Tool::Ruff, "")];
    let mut rows = Rows::new(vec![0, 1], &checks, shared(4, 16));
    assert_eq!(rows.start(), Some((1, on(4))));
    assert_eq!(rows.start(), Some((0, low(4))));
    rows.ended(1, false);
    assert!(
        rows.wanted() >= 4,
        "the compilers did not end with the checker"
    );
}

#[test]
fn a_wide_grant_from_test_history_still_pays_each_compiler_in_full() {
    let checks = [need(Tool::Clippy, "a")];
    assert_eq!(starts(&checks, shared(28, 12)), [(0, on(10))]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_waiting_checker_gets_the_released_memory_before_another_compiler() {
    let needs = [
        need(Tool::Tsc, ""),
        need(Tool::Tsc, ""),
        need(Tool::Clippy, "a"),
    ];
    let mut rows = Rows::new(vec![0, 1, 2], &needs, shared(4, 10));
    assert_eq!(rows.start(), Some((0, on(4))));
    let (unit, mut share) = rows.start().unwrap();
    assert_eq!(unit, 2);
    rows.connect(unit, &mut share);
    assert!(share.pipe.is_some());
    assert_eq!(rows.start(), None);
    rows.ended(0, false);
    rows.set_width(8);
    assert_eq!(rows.start(), Some((1, on(8))));
    assert_eq!(rows.start(), None);
    assert_eq!(rows.compilers.len(), 1);
    rows.ended(1, false);
    rows.set_width(8);
    assert_eq!(rows.held(), 8, "the compilers get the rest");
    rows.ended(unit, false);
}

#[cfg(target_os = "linux")]
#[test]
fn ending_the_last_check_settles_a_return_even_without_reserve_loans() {
    use fastgate_queue::{Probe, Queue, Store};
    use fastgate_schedule::{Machine, Request, Wait};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let limits = Limits::test_defaults().lending(false);
    let mut queue = Queue::new(store.clone(), limits);
    queue.probe = Probe::Fixed(Machine::fixed(8, 32 * GIB, 32 * GIB));
    queue.cgroups.clear();
    queue.scopes = false;
    queue.follow_jobs();
    let mut ask = Request::fixture("lint", 4, GIB);
    ask.ask.threads_min = 1;
    let lease = queue.admit(ask, Wait::No, &mut |_| {}).unwrap();
    let peer = queue
        .admit(Request::fixture("peer", 1, GIB), Wait::No, &mut |_| {})
        .unwrap();
    // Simulate a running tool with all four jobs still in flight.
    let mut record = store.launch_record(lease.run()).unwrap().unwrap();
    record.stage = fastgate_queue::store::Stage::Running;
    let path = store.lease_path(lease.run()).with_extension("run");
    std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    let events = lease.capacity_events(&limits, true, || {}).unwrap();
    let now = Use {
        width: 4,
        wanted: 1,
    };
    let width = events
        .adjust(&lease, now, |_| Ok::<_, Box<fastgate_diag::Diagnostic>>(4))
        .unwrap();
    assert_eq!(width, 1);
    assert_eq!(lease.sync_growth().unwrap(), 4, "still in flight");
    let mut rows = Rows::new(Vec::new(), &[], shared(width, 1));
    rows.finish(&lease, &events);
    let left = lease.sync_growth().unwrap();
    peer.release().unwrap();
    lease.release().unwrap();
    assert_eq!(left, 1, "the last tool ended");
}
