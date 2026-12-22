//! The ask of a run on an 8-core machine with 32 GB, which is 6 threads and 25.6 GiB to fastgate.

use super::*;
use crate::{Probe, Queue};
use fastgate_base::RunId;
use fastgate_schedule::Wait;
use fastgate_schedule::model::{Limits, Machine};

const GIB: u64 = 1 << 30;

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
    queue.size_first(&mut request, u64::MAX).expect("sized");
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
    history.record_stop(cap).unwrap();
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
