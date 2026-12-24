//! Each place that changes the threads of a run notes it in the run's record, with what the queue saw
//! where it looked at the queue for it.

use super::raise::without_a_slice;
use super::*;
use fastgate_base::widths::Cores;

/// The changes of the run so far: the threads, the memory in GiB, and the threads that the queue saw
/// with other runs, if it looked.
fn changes(lease: &Lease) -> Vec<(u32, u64, Option<f64>)> {
    let entries = lease
        .widths()
        .map_or_else(Vec::new, |widths| widths.entries);
    let told = |width: Width| {
        assert_eq!(width.kind, Kind::Changed);
        let granted = width.queue_saw.map(|saw| saw.granted.number());
        (width.threads, width.memory_bytes / GIB, granted)
    };
    entries.into_iter().map(told).collect()
}

fn store() -> (tempfile::TempDir, Store) {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::at(temp.path()).unwrap();
    (temp, store)
}

fn peer(store: &Store, threads: u32) -> crate::store::LeaseFile {
    let peer = model::Lease::fixture(Ticket::fixture("peer", threads, GIB), threads);
    let admission = store.admission().unwrap();
    store.write_lease(&admission, &peer).unwrap()
}

#[test]
fn a_run_notes_the_threads_that_it_takes_and_those_that_it_gives_back() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let _peer = peer(&store, 5);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(lease.widths(), None, "nothing to say yet");
    assert_eq!(events.grow(&lease, 1, 6), 6);
    assert_eq!(events.grow(&lease, 6, 6), 6);
    assert_eq!(changes(&lease), [(6, 1, Some(5.0))], "no change, no entry");
    lease.narrow(3).unwrap();
    assert_eq!(changes(&lease), [(6, 1, Some(5.0)), (3, 1, None)]);
    let saw = lease.widths().unwrap().entries[0].queue_saw.unwrap();
    assert_eq!((saw.busy, saw.others), (None, None), "no time was measured");
}

/// The run is told of more memory that its slice never gets, so it goes back to what it has.
#[test]
fn a_run_notes_that_the_memory_for_its_threads_did_not_come() {
    let (_temp, store) = store();
    let (lease, events) = without_a_slice(&store);
    assert_eq!(events.grow(&lease, 1, 8), 1);
    let nobody = Some(0.0);
    assert_eq!(changes(&lease), [(8, 16, nobody), (1, 4, None)]);
    assert_eq!(events.grow(&lease, 1, 8), 2);
    assert_eq!(changes(&lease)[2..], [(2, 4, nobody)]);
}

/// A gate takes back what a step that ended had borrowed on its grant.
#[test]
fn a_gate_notes_the_threads_that_it_takes_back_from_a_step() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(events.grow(&lease, 1, 6), 6);
    lease.end_loans().unwrap();
    assert_eq!(changes(&lease), [(6, 1, Some(0.0)), (1, 1, None)]);
}

/// The record of a run that an older version started has no entries, and stays readable.
#[test]
fn a_record_without_entries_opens_and_gets_the_next_one() {
    let (_temp, store) = store();
    let (lease, q) = running(&store);
    let registration = lease.registration();
    let record = store.registered_launch(&registration).unwrap();
    let written = serde_json::to_value(&record).unwrap();
    assert!(
        written.get("widths").is_none(),
        "as an older one: {written}"
    );
    let events = lease.subscribe(q, 8, || {}).unwrap();
    assert_eq!(events.grow(&lease, 1, 4), 4);
    let entry = lease.widths().unwrap().entries[0];
    assert_eq!((entry.threads, entry.memory_bytes), (4, GIB));
    let since = store.registered_launch(&registration).unwrap();
    assert_eq!(since.width_since_ms, Some(entry.at_ms));
    assert_eq!(entry.queue_saw.unwrap().granted, Cores::default());
}
