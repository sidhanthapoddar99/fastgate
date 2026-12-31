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

#[test]
fn larger_builds_share_the_grant_without_taking_the_compilers_half() {
    let gib = 1 << 30;
    for (memory, limit) in [
        (1, 1),
        (gib, gib / 4),
        (2 * gib, gib / 2),
        (3 * gib, gib),
        (4 * gib, 2 * gib),
        (16 * gib, 8 * gib),
    ] {
        let limits = TempLimits::for_memory(memory);
        assert_eq!(limits.tmpdir, limit, "grant of {memory}");
        assert!(limits.scratch <= 256 << 20);
    }
}

#[test]
fn a_service_without_reservation_reads_as_before_and_omits_the_field() {
    let legacy = serde_json::json!({"name": "db", "limit": 6u64 << 30});
    let service: Service = serde_json::from_value(legacy).unwrap();
    assert_eq!(service.reservation, None);
    let written = serde_json::to_value(&service).unwrap();
    assert!(written.get("reservation").is_none(), "{written}");

    let with_res = Service {
        fixed: false,
        name: "db".into(),
        limit: 6 << 30,
        reservation: Some(3 << 30),
    };
    let roundtrip: Service =
        serde_json::from_value(serde_json::to_value(&with_res).unwrap()).unwrap();
    assert_eq!(roundtrip, with_res);
}
