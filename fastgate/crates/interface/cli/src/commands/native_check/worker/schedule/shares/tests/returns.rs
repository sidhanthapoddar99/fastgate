//! Freed memory goes to a waiting check, and the last compiler pays back its threads.
use super::*;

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
