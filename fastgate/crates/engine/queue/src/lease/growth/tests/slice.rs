//! A run whose memory limit is a cgroup's. Only Linux has one, and only there a run reads what it
//! holds from it.

use super::raise::without_a_slice;
use super::widths::{changes, store};
use super::*;
use crate::store::fake_cpu::Counters;
use fastgate_base::widths::FewThreads;
use fastgate_schedule::run_table::{Allowance, Next, Takes};

/// systemd could not be asked, so the run goes on with the memory it has: it asks no second time, and
/// takes only the threads that this memory pays for. Its peers get back what it was promised.
#[test]
fn a_limit_that_nobody_can_raise_leaves_the_run_what_it_has() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (lease, events) = without_a_slice(&store);
    assert_eq!(grow(&events, &lease, 1, 8), 1);
    assert_eq!(grow(&events, &lease, 1, 8), 2);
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
    let (_lease, mut events) = without_a_slice(&store);
    events.queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 22 * GIB));
    let slice = store.root().join("cgroups/no.slice");
    std::fs::create_dir_all(&slice).unwrap();
    std::fs::write(slice.join("memory.current"), (20 * GIB).to_string()).unwrap();
    let stat = format!(
        "anon {}\nshmem 0\nactive_file {}\ninactive_file 0\n",
        2 * GIB,
        18 * GIB
    );
    std::fs::write(slice.join("memory.stat"), stat).unwrap();
    let admission = store.admission().unwrap();
    let offer = events.offer(&store, &admission, (1, 8), (4 * GIB, 0, true), None, None);
    // Eight of sixteen free threads get half of the 22 GiB that are free and the 2 it holds.
    assert_eq!(offer.unwrap().memory, 12 * GIB);
}

/// Clean file cache earns room only once, also when a run asks to grow.
#[test]
fn a_run_that_grows_below_a_limit_is_not_kept_from_its_own_memory() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    let (_lease, events) = without_a_slice(&store);
    let slice = store.root().join("cgroups/no.slice");
    std::fs::create_dir_all(&slice).unwrap();
    let parent = slice.parent().unwrap();
    for dir in [parent, &slice] {
        std::fs::write(dir.join("memory.current"), (4 * GIB).to_string()).unwrap();
        let stat = format!(
            "anon {GIB}\nshmem 0\nfile {0}\nactive_file 0\ninactive_file {0}\nfile_mapped 0\n\
             unevictable 0\nfile_dirty 0\nfile_writeback 0\n",
            3 * GIB
        );
        std::fs::write(dir.join("memory.low"), "0").unwrap();
        std::fs::write(dir.join("memory.min"), "0").unwrap();
        std::fs::write(dir.join("memory.stat"), stat).unwrap();
    }
    let limit = parent.join("memory.max");
    std::fs::write(limit, (24 * GIB).to_string()).unwrap();
    let admission = store.admission().unwrap();
    let offer = events.offer(&store, &admission, (1, 8), (4 * GIB, 0, true), None, None);
    // Eight of sixteen free threads get half of the 24 GiB.
    assert_eq!(offer.unwrap().memory, 12 * GIB);
}

/// The run is told of more memory that its slice never gets, so it goes back to what it has.
#[test]
fn a_run_notes_that_the_memory_for_its_threads_did_not_come() {
    let (_temp, store) = store();
    let (lease, events) = without_a_slice(&store);
    assert_eq!(grow(&events, &lease, 1, 8), 1);
    let nobody = Some(0.0);
    assert_eq!(changes(&lease), [(8, 16, nobody), (1, 4, None)]);
    assert_eq!(grow(&events, &lease, 1, 8), 2);
    assert_eq!(changes(&lease)[2..], [(2, 4, nobody)]);
}

/// A run on one thread of eight, whose 2 GiB pay for one thread and whose programs hold 512 MiB. Its
/// memory may grow, and 6 GiB of the computer's are free. It is alone on 16 cores, of which it keeps
/// one busy.
fn on_few_threads(store: &Store) -> (Lease, CapacityEvents) {
    let mut q = Queue::new(store.clone(), model::Limits::fixture(GIB / 4));
    q.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 6 * GIB));
    let mut ticket = Ticket::fixture("run", 8, 2 * GIB);
    ticket.ask.threads_min = 1;
    ticket.ask.grow = Some(model::Growth {
        per_thread: 2 * GIB,
        most: 32 * GIB,
        ..Default::default()
    });
    ticket.ask = ticket.ask.granted(2 * GIB);
    let record = model::Lease::fixture(ticket, 1);
    let slice = store.root().join("cgroups/run.slice");
    std::fs::create_dir_all(&slice).unwrap();
    std::fs::write(slice.join("memory.current"), (GIB / 2).to_string()).unwrap();
    let stat = format!(
        "anon {}\nshmem 0\nactive_file 0\ninactive_file 0\n",
        GIB / 2
    );
    std::fs::write(slice.join("memory.stat"), stat).unwrap();
    let mut launch = LaunchRecord::for_ticket(&record.ticket);
    launch.stage = Stage::Running;
    launch.slice_dir = Some(slice);
    let admission = store.admission().unwrap();
    let file = store
        .write_lease_with_launch(&admission, &record, &launch)
        .unwrap();
    admission.release().unwrap();
    let lease = Lease::held(&q, record, file, Duration::ZERO, GIB);
    let counters = Counters {
        cpus: 16,
        busy: 1,
        runs: [("run", 1)].into(),
    };
    counters.clone().set();
    store.seed_cpu(&counters, 1_000, &store.scan().unwrap().leases);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    (lease, events)
}

/// The queue counts 2 GiB for each thread and gives the run its part of the 6 GiB that are free, which
/// pays for no second one. One of its tests uses a quarter of that, so 15 cores stay idle beside memory
/// for more tests. Each look that finds this while a test waits makes the noted time longer. A look
/// that finds nothing waiting ends it.
#[test]
fn a_run_notes_how_long_only_the_count_kept_it_on_few_threads() {
    let (_temp, store) = store();
    let (lease, events) = on_few_threads(&store);
    let memory = 2 * GIB;
    let (_dir, _run, turns) = crate::run_table::tests::turns(memory);
    turns.width(Some(1)).unwrap();
    let launch = |place| {
        let next = Next::Case {
            failed: false,
            takes: Takes::Unknown,
        };
        let name = format!("check{place}");
        turns.launch((&name, place), next, (GIB / 2, None)).unwrap()
    };
    let (mut width, mut allowance) = (1, Allowance { memory, most: None });
    let mut look = || {
        events
            .adjust_table(&lease, 8, &|| true, &turns, &mut width, &mut allowance)
            .unwrap();
        let noted = lease.widths().map(|widths| widths.few_threads);
        noted.unwrap_or_default()
    };
    let first = launch(1).unwrap();
    assert!(look().is_empty(), "nothing waits");
    assert!(launch(2).is_none());
    let noted = look();
    let [once] = noted[..] else {
        panic!("one time: {noted:?}")
    };
    let expected = FewThreads {
        from_ms: once.from_ms,
        until_ms: once.from_ms,
        threads: 1,
        most: 8,
        idle: once.idle,
        free_bytes: 6 * GIB,
        test_bytes: GIB / 2,
    };
    assert_eq!(once, expected);
    assert!((once.idle.number() - 15.0).abs() < 0.5, "{once:?}");
    std::thread::sleep(Duration::from_millis(5));
    let noted = look();
    assert_eq!((noted.len(), noted[0].from_ms), (1, once.from_ms));
    assert!(noted[0].until_ms > once.until_ms, "{noted:?}");

    first.end().unwrap();
    assert_eq!(look().len(), 1, "a thread is free");
    let second = launch(2).unwrap();
    assert!(launch(3).is_none());
    assert_eq!(
        look().len(),
        2,
        "the look between them ended the first time"
    );
    events.checks_wait(false);
    let _other = peer(&store);
    assert_eq!(look().len(), 2, "another run can be the reason");
    second.end().unwrap();
}

fn peer(store: &Store) -> crate::store::LeaseFile {
    let peer = model::Lease::fixture(Ticket::fixture("peer", 1, GIB), 1);
    let admission = store.admission().unwrap();
    store.write_lease(&admission, &peer).unwrap()
}
