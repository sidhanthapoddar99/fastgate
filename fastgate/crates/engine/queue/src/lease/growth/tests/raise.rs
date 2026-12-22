//! The run's limit goes up, or does not, and the queue hears of it, or does not.

use super::*;

/// A live run on one thread with 4 GiB that may grow to 16, whose slice is not there, so systemd
/// never raises its limit.
fn without_a_slice(store: &Store) -> (Lease, CapacityEvents) {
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
    let record = model::Lease::fixture(ticket, 1);
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.slice_dir = Some(store.root().join("no.slice"));
    let admission = store.admission().unwrap();
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    admission.release().unwrap();
    let lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    (lease, events)
}

/// systemd could not be asked, so the run goes on with the memory it has: it asks no second time, and
/// takes only the threads that this memory pays for. Its peers get back what it was promised.
#[test]
fn a_limit_that_nobody_can_raise_leaves_the_run_what_it_has() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, events) = without_a_slice(&store);
    assert_eq!(events.grow(&lease, 1, 8), 1);
    assert_eq!(events.grow(&lease, 1, 8), 2);
    assert_eq!(lease.runner_memory(), 4 * GIB);
    let record = store.registered_launch(&lease.registration()).unwrap();
    assert_eq!(record.expanded_memory, None);
    assert_eq!(record.runner_memory(lease.record()).unwrap(), 4 * GIB);
    let scan = store.scan().unwrap();
    let live = scan.registered(&lease.registration()).unwrap();
    assert_eq!(live.lease.grant.memory, 4 * GIB);
    assert_eq!(live.charged(), 4 * GIB);
}

/// The machine counts the run's file cache as free already, so only what its programs hold comes on
/// top of that when the run asks for more.
#[test]
fn the_file_cache_of_a_run_is_not_counted_as_free_twice() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, mut events) = without_a_slice(&store);
    events.queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 22 * GIB));
    let slice = store.root().join("no.slice");
    std::fs::create_dir(&slice).unwrap();
    std::fs::write(slice.join("memory.current"), (20 * GIB).to_string()).unwrap();
    let stat = format!(
        "anon {}\nshmem 0\nactive_file {}\ninactive_file 0\n",
        2 * GIB,
        18 * GIB
    );
    std::fs::write(slice.join("memory.stat"), stat).unwrap();
    events.grow(&lease, 1, 8);
    let record = store.registered_launch(&lease.registration()).unwrap();
    // Eight of sixteen free threads get half of the 22 GiB that are free and the 2 it holds.
    assert_eq!(record.promised_memory, Some(12 * GIB));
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
    let lock = temp.path().join("admit.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    assert!(!events.raised(&lease, (&promised, 16 * GIB), 1));
    assert_eq!(events.grow(&lease, 1, 8), 1);
    let record = store.registered_launch(&registration).unwrap();
    assert_eq!(record, promised);
    std::fs::remove_dir(&lock).unwrap();
    assert_eq!(events.grow(&lease, 1, 8), 2);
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
    *lock(&events.limit) = Limit::Awaited;
    assert_eq!(events.grow(&lease, 1, 8), 2);
    let record = store.registered_launch(&lease.registration()).unwrap();
    assert_eq!(record.promised_memory, Some(16 * GIB));
    assert_eq!(lease.runner_memory(), 4 * GIB);
    assert_eq!(*lock(&events.limit), Limit::Awaited);
}

/// A limit that systemd was once asked for can still come, so a smaller one that came leaves it
/// charged.
#[test]
fn a_smaller_raise_leaves_a_higher_promise_charged() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, events) = without_a_slice(&store);
    let read = || store.registered_launch(&lease.registration()).unwrap();
    let mut promised = read();
    promised.promised_memory = Some(16 * GIB);
    let admission = store.admission().unwrap();
    store
        .write_launch(&admission, lease.run(), &promised)
        .unwrap();
    admission.release().unwrap();
    for (raised, left) in [(8, Some(16 * GIB)), (16, None)] {
        events.tell(&lease, Some(raised * GIB), 1).unwrap();
        let record = read();
        assert_eq!(record.expanded_memory, Some(raised * GIB));
        assert_eq!(record.promised_memory, left);
        assert_eq!(record.charged_memory(lease.record()).unwrap(), 16 * GIB);
    }
}

/// A run that borrows takes its usual part first, with the memory for it. When its limit does not go
/// up, the loan goes as far as the memory the run has, and a limit that may still come stays charged.
#[test]
fn a_loan_neither_uses_a_promise_nor_drops_one_that_can_come_true() {
    let asked = [
        (false, None, Limit::Unreachable),
        (true, Some(16 * GIB), Limit::Awaited),
    ];
    for (asked, promise, limit) in asked {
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
            *lock(&events.limit) = Limit::Awaited;
        }
        let now = Use {
            width: 1,
            wanted: 8,
        };
        let next = events.adjust(&lease, now, |_| Ok::<_, Box<fastgate_diag::Diagnostic>>(1));
        assert_eq!(next.unwrap(), 2, "4 GiB hold two threads");
        assert_eq!(*lock(&events.limit), limit);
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
    assert_eq!(events.grow(&lease, 1, 8), 2);
    let record = store.registered_launch(&lease.registration()).unwrap();
    assert_eq!(record.promised_memory, None);
    assert_eq!(*lock(&events.limit), Limit::Fixed);
}
