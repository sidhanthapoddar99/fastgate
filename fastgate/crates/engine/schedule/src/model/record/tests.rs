//! What two versions of fastgate read of each other's records in one queue.

use super::*;

/// A fastgate before this one writes an empty `locks` with every ask, and reads an ask without it
/// as one with none.
#[test]
fn a_record_with_the_empty_locks_of_an_older_fastgate_reads_the_same() {
    let lease = Lease::fixture(Ticket::fixture("older", 4, 1 << 30), 2);
    let mut record = serde_json::to_value(&lease).expect("a record");
    let ask = record["ask"].as_object_mut().expect("an ask");
    assert!(ask.insert("locks".into(), serde_json::json!({})).is_none());
    let read: Lease = serde_json::from_value(record).expect("it reads");
    assert_eq!(read, lease);
}
