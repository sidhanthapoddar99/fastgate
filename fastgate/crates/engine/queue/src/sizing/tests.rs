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
    let most = queue.most_asked(&sized(&queue, dir.path())).unwrap();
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

#[test]
fn no_run_asks_for_more_than_32_gib_because_it_was_stopped() {
    let dir = tempfile::tempdir().expect("temp");
    let queue = queue(dir.path(), 256);
    let mut request = sized(&queue, dir.path());
    let history = queue.size_from_history(&mut request, "work").unwrap();
    history.record_stop(30 * GIB).unwrap();
    queue.size_from_history(&mut request, "work").unwrap();
    assert_eq!(request.ask.memory, 32 * GIB);
}

/// 96 threads and 370 GiB: the grant follows the threads, a run beside it still starts with its
/// first ask, and the next run of the same work gets the same again.
#[test]
fn a_large_machine_gives_a_wide_run_memory_for_all_of_its_threads() {
    let dir = tempfile::tempdir().expect("temp");
    let mut queue = queue(dir.path(), 370);
    queue.probe = Probe::Fixed(Machine::fixed(96, 370 * GIB, 363 * GIB));
    let grant = |request: Request| {
        assert!(request.ask.memory <= 32 * GIB, "it waits for no more");
        let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
        (lease.threads(), lease.memory())
    };
    let (threads, memory) = grant(sized(&queue, dir.path()));
    assert!(threads > 64 && memory > 100 * GIB, "{threads} {memory}");
    for needs in [3 * GIB, 60 * GIB] {
        let mut request = sized(&queue, dir.path());
        let key = needs.to_string();
        let history = queue.size_from_history(&mut request, &key).unwrap();
        history.record_stop(needs).unwrap();
        let mut again = sized(&queue, dir.path());
        queue.size_from_history(&mut again, &key).unwrap();
        assert_eq!(grant(again), (threads, memory));
    }
}

/// Up to 64 GiB for fastgate, the ask is what it was before a grant could pass 32 GiB.
#[test]
fn a_small_machine_asks_for_what_it_asked_for() {
    for memory in [8, 16, 32] {
        let dir = tempfile::tempdir().expect("temp");
        let queue = queue(dir.path(), memory);
        let request = sized(&queue, dir.path());
        let growth = request.ask.grow.expect("grows");
        assert_eq!(growth.most, queue.most_asked(&request).unwrap());
        assert_eq!(growth.wide, growth.most);
    }
}
