//! The ask of a run on an 8-core machine with 32 GB, which is 6 threads and 25.6 GiB to fastgate.

use super::*;
use crate::{Probe, Queue};
use fastgate_base::RunId;
use fastgate_schedule::Wait;
use fastgate_schedule::model::{Limits, Machine};
use std::time::Instant;

const GIB: u64 = 1 << 30;
/// How soon a run counts as starved here, and a time to wait. A busy machine uses up neither before
/// the first look.
const STARVES: Duration = Duration::from_secs(2);
const LONG: Duration = Duration::from_secs(30);

fn queue(dir: &std::path::Path, memory: u64) -> Queue {
    let store = Store::at(&dir.join("queue")).expect("store");
    let mut queue = Queue::new(store, Limits::test_defaults());
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(8, memory * GIB, memory * GIB));
    queue.cgroups.clear();
    queue
}

fn sized(queue: &Queue, dir: &std::path::Path) -> Request {
    let run = RunId::new("first").expect("id");
    let mut request = crate::ticket::fixture(run, dir, "p", "t", 1, 1);
    request.ask.threads_max = u32::MAX;
    queue.size_first(&mut request).expect("sized");
    request
}

#[test]
fn a_first_run_waits_for_4_gib_and_gets_2_for_each_thread() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 32);
    let request = sized(&queue, dir.path());
    assert_eq!(request.ask.memory, 4 * GIB);
    let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
    // This queue always has eight threads and reserves two.
    assert_eq!(lease.memory(), 12 * GIB);
}

/// Sizes the next run after one was stopped at `cap` bytes.
fn after_stop_at(queue: &Queue, dir: &std::path::Path, cap: u64) -> Request {
    let mut request = sized(queue, dir);
    let history = queue.size_from_history(&mut request, "work").unwrap();
    history.stopped(cap, false, None).unwrap();
    let mut request = sized(queue, dir);
    queue.size_from_history(&mut request, "work").unwrap();
    request
}

#[test]
fn a_stopped_run_waits_for_its_cap_and_gets_twice_that_when_it_is_free() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 32);
    let most = queue.most_memory(&sized(&queue, dir.path())).unwrap();
    assert!((25 * GIB..26 * GIB).contains(&most), "{most}");
    for (cap, gets) in [(4, 12 * GIB), (12, 24 * GIB), (24, most)] {
        let request = after_stop_at(&queue, dir.path(), cap * GIB);
        assert_eq!(request.ask.memory, cap * GIB);
        let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
        assert_eq!(lease.memory(), gets);
    }
}

/// One thread is a small part of a large machine, and its part of the memory is less than 8 GiB.
#[test]
fn a_stopped_run_on_one_thread_gets_twice_its_cap_too() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 123);
    queue.probe = Probe::Fixed(Machine::fixed(32, 123 * GIB, 123 * GIB));
    let mut request = after_stop_at(&queue, dir.path(), 4 * GIB);
    request.ask.threads_max = 1;
    let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
    assert_eq!(lease.memory(), 8 * GIB);
}

/// Other programs hold 21 GiB for good, so twice the cap can never be free.
#[test]
fn a_stopped_run_starts_where_twice_its_cap_can_never_be_free() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 64);
    queue.probe = Probe::Fixed(Machine::fixed(32, 64 * GIB, 43 * GIB));
    let cap = 83 * GIB / 2;
    let request = after_stop_at(&queue, dir.path(), cap);
    let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
    assert_eq!(lease.memory(), cap);
}

/// The machine with `free` GiB above the floor, which other programs leave.
fn leaving(queue: &mut Queue, total: u64, free: u64) {
    let floor = 3 * GIB / 2;
    queue.probe = Probe::Fixed(Machine::fixed(8, total * GIB, free * GIB + floor));
}

/// What a run that may wait for `limit` does: the memory it waits for at first, if it waits, and the
/// memory it then starts with, or `None` when its time ends first.
fn offered(queue: &Queue, request: Request, limit: Duration) -> (Option<u64>, Option<u64>) {
    use fastgate_schedule::schedule::{Reason, Verdict};
    let mut first = None;
    let limit = Wait::Until(Instant::now() + limit);
    let lease = queue.admit(request, limit, &mut |verdict| {
        if let Verdict::Waits {
            reason: Reason::Floor { need, .. },
            ..
        } = verdict
        {
            first = first.or(Some(*need));
        }
    });
    let memory = lease.map(|lease| lease.memory()).map_err(|end| {
        let need = first.expect("it waits for memory");
        let named = format!("(job {}", fastgate_base::format::bytes(need));
        assert!(end.cause.contains(&named), "{end}");
        assert!(end.cause.contains("admission deadline expired"), "{end}");
    });
    (first, memory.ok())
}

/// Three quarters of the ask are free each time, which is less than what was too little. The run
/// waits for more, but only until it counts as starved.
#[test]
fn a_stopped_run_waits_a_while_for_the_cap_that_stopped_it() {
    let offers = |(cap, free, waits): (u64, u64, bool)| {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 32);
        queue.limits.starve_after = STARVES;
        leaving(&mut queue, 32, free);
        let request = after_stop_at(&queue, dir.path(), cap * GIB);
        let first = waits.then_some(cap * GIB);
        let answer = (first, Some(free * GIB));
        assert_eq!(offered(&queue, request, LONG), answer, "{cap} {free}");
    };
    // At once, so the test takes one wait and not five.
    std::thread::scope(|all| {
        for case in [
            (4, 3, true),
            (12, 9, true),
            (12, 11, true),
            (12, 12, false),
            (22, 20, true),
            // Nearly all of the 25.6 GiB it may ever get, which others may hold for good.
            (24, 20, false),
            (24, 24, false),
        ] {
            all.spawn(move || offers(case));
        }
    });
}

/// A run that has less time than that waits for half of it, and does not end without a verdict.
#[test]
fn a_stopped_run_with_little_time_still_starts_on_what_is_free() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 16);
    let floor = 3 * GIB / 2;
    let (cap, free) = (41 * GIB / 4, 19 * GIB / 2);
    queue.probe = Probe::Fixed(Machine::fixed(8, 16 * GIB, free + floor));
    let request = after_stop_at(&queue, dir.path(), cap);
    let started = Instant::now();
    let limit = Duration::from_secs(3);
    assert!(queue.limits.starve_after > limit);
    assert_eq!(offered(&queue, request, limit), (Some(cap), Some(free)));
    // The clock of Windows moves in steps of up to 16 ms, so a wait can end that much early.
    assert!(started.elapsed() + Duration::from_millis(16) >= limit / 2);
}

/// It starts at once or leaves, so it takes what there is.
#[test]
fn a_stopped_run_that_may_not_wait_starts_on_what_is_free() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 32);
    leaving(&mut queue, 32, 9);
    let request = after_stop_at(&queue, dir.path(), 12 * GIB);
    let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
    assert_eq!(lease.memory(), 9 * GIB);
}

/// The run had all it may ever get. Waiting for the whole of that again could last for ever, and
/// would bring it no more.
#[test]
fn a_run_stopped_with_all_it_may_get_does_not_wait_for_all_of_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 32);
    let most = queue.most_memory(&sized(&queue, dir.path())).unwrap();
    leaving(&mut queue, 32, 20);
    for cap in [most, 2 * most] {
        let request = after_stop_at(&queue, dir.path(), cap);
        assert_eq!(offered(&queue, request, LONG), (None, Some(20 * GIB)));
    }
}

/// A run that ended well and used `peak` bytes.
fn used(peak: u64) -> crate::history::MeasuredRun {
    use crate::launch::{Ended, Finished};
    let used = crate::history::Measured {
        at_ms: 1,
        peak,
        cpu_usec: None,
        wall_ms: 1,
    };
    let finished = Finished {
        ended: Ended::Exited(crate::machine::procs::status_from_code(0)),
        wall_ms: 1,
        measured: Some(used),
        left: 0,
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        kernel_memory_peak: None,
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
        disk_low: None,
        ledger_warning: None,
    };
    crate::history::MeasuredRun::judged(&finished, 0).expect("measured")
}

/// A run that used 8 GiB asks for 10, and three quarters of that are less than 8.
#[test]
fn a_run_waits_a_while_for_what_an_earlier_one_used() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 32);
    queue.limits.starve_after = STARVES;
    let mut request = sized(&queue, dir.path());
    let history = queue.size_from_history(&mut request, "work").unwrap();
    history.record_whole(used(8 * GIB), None).unwrap();
    for (free, waits) in [(31, true), (32, false), (36, false)] {
        let floor = 3 * GIB / 2;
        queue.probe = Probe::Fixed(Machine::fixed(8, 32 * GIB, free * GIB / 4 + floor));
        let mut request = sized(&queue, dir.path());
        queue.size_from_history(&mut request, "work").unwrap();
        assert_eq!(request.ask.memory, 10 * GIB);
        let answer = (waits.then_some(8 * GIB), Some(free * GIB / 4));
        assert_eq!(
            offered(&queue, request, LONG),
            answer,
            "{free} quarters of a GiB"
        );
    }
}

/// Only the machine and its budget limit one run, not a number of its own.
#[test]
fn a_run_alone_gets_memory_for_every_thread_it_is_granted() {
    for (threads, memory, granted) in [
        (8, 32, 12),
        // More would be free here. Half of it stays free for the next run.
        (16, 32, 16),
        (32, 64, 32),
        (32, 123, 48),
        (96, 369, 144),
    ] {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), memory);
        queue.probe = Probe::Fixed(Machine::fixed(threads, memory * GIB, memory * GIB));
        let request = sized(&queue, dir.path());
        // It waits for no more than on a small machine.
        assert_eq!(request.ask.memory, 4 * GIB);
        let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
        assert_eq!(lease.memory() / GIB, granted, "{threads} threads");
    }
}

#[test]
fn a_stopped_run_on_a_large_machine_gets_twice_its_cap_too() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 256);
    for cap in [30, 60] {
        let request = after_stop_at(&queue, dir.path(), cap * GIB);
        assert_eq!(request.ask.memory, cap * GIB);
        let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
        assert_eq!(lease.memory(), 2 * cap * GIB);
    }
}

/// What gates used says nothing as long as all of them got through.
#[test]
fn a_gate_asks_by_earlier_ones_only_once_one_was_stopped() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 32);
    let gate = || {
        let mut request = sized(&queue, dir.path());
        let history = queue.size_gate_from_history(&mut request, "gate").unwrap();
        (request.ask.memory, history)
    };
    let (first, history) = gate();
    history.record_whole(used(8 * GIB), Some(6)).unwrap();
    assert_eq!(gate().0, first);
    gate().1.stopped(12 * GIB, false, None).unwrap();
    assert_eq!(gate().0, 12 * GIB);
    // A whole gate that got through says what is enough, and the later ones keep to that.
    gate().1.record_whole(used(16 * GIB), Some(6)).unwrap();
    assert_eq!(gate().0, 20 * GIB);
}

/// What earlier runs say about a loan is in the ask of a run only where the machine lends, so a queue
/// that lends nothing holds the same entries as before.
#[test]
fn only_a_machine_that_lends_tells_a_run_what_its_threads_used() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 32);
    let history = queue.size_from_history(&mut sized(&queue, dir.path()), "work");
    let history = history.unwrap();
    history.record_whole(used(6 * GIB), Some(6)).unwrap();
    for (lends, measured) in [(false, false), (true, true)] {
        queue.limits.lends = lends;
        let mut request = sized(&queue, dir.path());
        queue.size_from_history(&mut request, "work").unwrap();
        let entry = serde_json::to_value(&request.ask).unwrap();
        assert_eq!(entry["grow"]["measured"].is_u64(), measured, "{entry}");
        assert_eq!(entry["no_loan"], serde_json::Value::Null);
    }
}

/// A run and a gate that had all of their memory get fewer threads next, and as much memory as the
/// measured ones need for each.
#[test]
fn a_run_that_had_all_its_memory_gets_fewer_threads_next() {
    type Sizes = fn(&Queue, &mut Request, &str) -> fastgate_diag::Result<WorkloadHistory>;
    let run: Sizes = Queue::size_from_history;
    let gate: Sizes = Queue::size_gate_from_history;
    for sizes in [run, gate] {
        let dir = tempfile::tempdir().expect("temp");
        let queue = queue(dir.path(), 32);
        let next = |least: u32| {
            let mut request = sized(&queue, dir.path());
            request.ask.threads_min = least;
            let history = sizes(&queue, &mut request, "work").unwrap();
            (request, history)
        };
        let (first, history) = next(1);
        let most = queue.most_memory(&first).unwrap();
        // It had 6 threads, and nearly all of its 25.6 GiB.
        history.stopped(24 * GIB, false, Some((6, most))).unwrap();
        let (request, _) = next(4);
        let ask = &request.ask;
        assert_eq!((ask.threads_min, ask.threads_max), (3, 3));
        let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
        assert_eq!(lease.threads(), 3);
        // Each of the three used 4 GiB, so 5 with headroom, and 24 hold four of them.
        history.record_whole(used(12 * GIB), Some(3)).unwrap();
        let (request, _) = next(1);
        assert_eq!(request.ask.threads_max, 4);
        assert_eq!(request.ask.memory, 20 * GIB, "enough for each of the four");
    }
}
