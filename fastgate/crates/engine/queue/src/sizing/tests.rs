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

#[test]
fn a_stopped_run_asks_for_twice_its_cap_up_to_what_the_machine_allows() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 32);
    let most = queue.most_memory(&sized(&queue, dir.path())).unwrap();
    assert!((25 * GIB..26 * GIB).contains(&most), "{most}");
    for (cap, asks) in [(4, 8 * GIB), (12, 24 * GIB), (24, most)] {
        let mut request = sized(&queue, dir.path());
        let history = queue.size_from_history(&mut request, "work").unwrap();
        history.record_stop(cap * GIB).unwrap();
        let mut request = sized(&queue, dir.path());
        queue.size_from_history(&mut request, "work").unwrap();
        assert_eq!(request.ask.memory, asks);
    }
}

/// Only the machine and its budget limit one run, not a number of its own.
#[test]
fn a_run_alone_gets_memory_for_every_thread_it_is_granted() {
    for (threads, memory, granted) in [(8, 32, 12), (32, 123, 48), (96, 369, 144)] {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), memory);
        queue.probe = Probe::Fixed(Machine::fixed(threads, memory * GIB, memory * GIB));
        let request = sized(&queue, dir.path());
        // It waits for no more than on a small machine.
        assert_eq!(request.ask.memory, 4 * GIB);
        let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
        assert_eq!(lease.memory(), granted * GIB, "{threads} threads");
    }
}

#[test]
fn a_stopped_run_on_a_large_machine_asks_for_twice_its_cap_too() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 256);
    for (cap, asks) in [(30, 60 * GIB), (60, 120 * GIB)] {
        let mut request = sized(&queue, dir.path());
        let history = queue.size_from_history(&mut request, "work").unwrap();
        history.record_stop(cap * GIB).unwrap();
        queue.size_from_history(&mut request, "work").unwrap();
        assert_eq!(request.ask.memory, asks);
    }
}
