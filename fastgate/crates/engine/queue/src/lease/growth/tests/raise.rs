//! The run's limit goes up, or does not, and the queue hears of it, or does not.

use super::*;

/// A live run on one thread with 4 GiB that may grow to 16, whose slice is not there, so systemd
/// never raises its limit. The store's folder stands for a cgroup above it, without a limit.
pub(super) fn without_a_slice(store: &Store) -> (Lease, CapacityEvents) {
    sliceless(store, false, 0)
}

/// The same run, worth `wanted` bytes on any width, on a machine that may lend its reserve.
fn sliceless(store: &Store, lends: bool, wanted: u64) -> (Lease, CapacityEvents) {
    let limits = model::Limits::fixture(GIB / 4).lending(lends);
    let mut q = Queue::new(store.clone(), limits);
    q.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    let mut ticket = Ticket::fixture("run", 8, 4 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.grow = Some(model::Growth {
        per_thread: 2 * GIB,
        most: 16 * GIB,
        wanted,
        ..Default::default()
    });
    ticket.ask = ticket.ask.granted(4 * GIB);
    ticket.bounds = vec![store.root().join("cgroups")];
    let record = model::Lease::fixture(ticket, 1);
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.slice_dir = Some(store.root().join("cgroups/no.slice"));
    let admission = store.admission().unwrap();
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    admission.release().unwrap();
    let lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    (lease, events)
}

/// The queue's lock fails once the limit was asked for, so nobody hears how that ended. The run
/// keeps its width, and the next look gives the threads and the memory back.
#[test]
fn a_lock_that_fails_after_the_raise_leaves_the_run_as_wide_as_it_was() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, events) = without_a_slice(&store);
    let registration = lease.registration();
    let mut promised = store.registered_launch(&registration).unwrap();
    (promised.expanded_threads, promised.promised_memory) = (Some(8), Some(16 * GIB));
    let admission = store.admission().unwrap();
    store
        .write_launch(&admission, lease.run(), &promised)
        .unwrap();
    admission.release().unwrap();
    let gate = temp.path().join("admit.lock");
    std::fs::remove_file(&gate).unwrap();
    std::fs::create_dir(&gate).unwrap();
    let mut raises = lock(&lease.raises);
    raises.awaited = Some(16 * GIB);
    assert!(!events.raised(&lease, &promised, (1, 8), &mut raises));
    drop(raises);
    assert_eq!(grow(&events, &lease, 1, 8), 1);
    let record = store.registered_launch(&registration).unwrap();
    assert_eq!(record, promised);
    std::fs::remove_dir(&gate).unwrap();
    assert_eq!(grow(&events, &lease, 1, 8), 2);
    let record = store.registered_launch(&registration).unwrap();
    assert_eq!(
        (record.expanded_threads, record.promised_memory),
        (Some(2), None)
    );
}

/// systemd was asked and may still raise the limit, so its peers go on counting the promise. The run
/// takes the threads that the memory it has pays for.
#[test]
fn a_limit_that_may_still_go_up_stays_charged() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, events) = without_a_slice(&store);
    let mut promised = store.registered_launch(&lease.registration()).unwrap();
    promised.promised_memory = Some(16 * GIB);
    let admission = store.admission().unwrap();
    store
        .write_launch(&admission, lease.run(), &promised)
        .unwrap();
    admission.release().unwrap();
    lock(&lease.raises).awaited = Some(16 * GIB);
    assert_eq!(grow(&events, &lease, 1, 8), 2);
    let record = store.registered_launch(&lease.registration()).unwrap();
    assert_eq!(record.promised_memory, Some(16 * GIB));
    assert_eq!(lease.runner_memory(), 4 * GIB);
    assert_eq!(lock(&lease.raises).awaited, Some(16 * GIB));
}

/// A run that borrows takes its usual part first, with the memory for it. When its limit does not go
/// up, the loan goes as far as the memory the run has, and a limit that may still come stays charged.
#[test]
fn a_loan_neither_uses_a_promise_nor_drops_one_that_can_come_true() {
    for (asked, promise) in [(false, None), (true, Some(16 * GIB))] {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::at(temp.path()).unwrap();
        let (lease, events) = sliceless(&store, true, 0);
        if asked {
            let mut promised = store.registered_launch(&lease.registration()).unwrap();
            promised.promised_memory = promise;
            let admission = store.admission().unwrap();
            store
                .write_launch(&admission, lease.run(), &promised)
                .unwrap();
            lock(&lease.raises).awaited = promise;
        }
        let now = Use {
            width: 1,
            wanted: 8,
        };
        let next = events.adjust(&lease, now, |_| Ok::<_, Box<fastgate_diag::Diagnostic>>(1));
        assert_eq!(next.unwrap(), 2, "4 GiB hold two threads");
        assert_eq!(lock(&lease.raises).awaited, promise);
        let record = store.registered_launch(&lease.registration()).unwrap();
        assert_eq!(
            (record.expanded_threads, record.promised_memory),
            (Some(2), promise)
        );
        assert!(store.scan().unwrap().damaged.is_empty());
    }
}

/// The memory of some runs is planned once, as a gate's is for all of its rungs. Such a run takes
/// threads as far as that memory reaches and asks for no more.
#[test]
fn a_run_that_keeps_its_memory_takes_threads_alone() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, _) = sliceless(&store, false, 8 * GIB);
    let limits = model::Limits::fixture(GIB / 4);
    let mut events = lease.capacity_events(&limits, false, || {}).unwrap();
    events.queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
    assert_eq!(grow(&events, &lease, 1, 8), 2);
    let record = store.registered_launch(&lease.registration()).unwrap();
    assert_eq!(record.promised_memory, None);
    assert_eq!(*lock(&lease.raises), Raises::default());
}
