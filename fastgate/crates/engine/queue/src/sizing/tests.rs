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
    let own = std::thread::available_parallelism().unwrap().get() as u64;
    let lease = queue.admit(request, Wait::No, &mut |_| {}).expect("starts");
    assert_eq!(lease.memory(), (2 * GIB * own.min(6)).max(4 * GIB));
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
