//! A run whose memory limit is a cgroup's. Only Linux has one, and only there a run reads what it
//! holds from it.

use super::raise::without_a_slice;
use super::widths::{changes, store};
use super::*;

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
    let offer = events.offer(&store, &admission, (1, 8), (4 * GIB, 0, true), None);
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
    let offer = events.offer(&store, &admission, (1, 8), (4 * GIB, 0, true), None);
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
