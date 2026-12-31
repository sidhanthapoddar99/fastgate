use super::*;

/// Every state of a receipt, printed by the code of fastgate 0.6.1: a service from its start to
/// its stop, a prepared service before and after its publication, and a copy of that one.
const STORED: &str = include_str!("written_by_0_6_1.txt");

#[test]
fn a_receipt_of_an_earlier_version_is_read_and_written_back_to_the_same_text() {
    let service = "a".repeat(64);
    assert_eq!(STORED.lines().count(), 6);
    for text in STORED.lines() {
        let (run, seq) = if text.contains("\"kept\"") {
            (&*service, 8)
        } else {
            ("run", 7)
        };
        let entry = Entry::decode(text, "home", run, seq).unwrap().unwrap();
        assert!(entry.stop.is_some());
        assert_eq!(entry.encode().unwrap(), text);
    }
}

#[test]
fn warm_copy_receipt_cannot_be_reclassified_or_moved_to_another_service() {
    let owner = Owner::new("home", "command", "run", 7);
    let mut entry = owner.intent("store", 1024);
    let id = "a".repeat(64);
    let mut service = Owner::new("home", "generation/1", &id, 8).intent("store", 1024);
    service.stop = Some(Stop {
        folder: (1, 2),
        data: (1, 3),
        order: 0,
        runner_memory: 8 << 30,
        cleanup_scope: None,
        retried: false,
        phase: Phase::Ready {
            digest: "f".repeat(64),
        },
    });
    assert_eq!(service.stop.as_ref().unwrap().recovery_memory(), 256 << 20);
    entry.pin = Some(Pin::for_service(&service).unwrap());
    let encoded = entry.encode().unwrap();
    let prefix = Entry::home_prefix("home");
    let pool = format!("{prefix}copy/{id}/");
    assert!(encoded.starts_with(&service.copy_prefix()));
    assert_eq!(service.copy_prefix(), format!("{pool}{}/", service.token));
    let read = |text: &str| Entry::decode(text, "home", "run", 7);
    assert!(read(&encoded).unwrap().is_some());
    assert!(read(&encoded.replacen(service.token.as_str(), "different", 1)).is_err());
    assert!(read(&encoded.replacen(&pool, &prefix, 1)).is_err());
    assert!(read(&encoded.replacen(&id, &"b".repeat(64), 1)).is_err());
}

#[test]
fn a_copy_cleanup_needs_only_a_small_helper() {
    let mut stop = Entry::decode(STORED.lines().next().unwrap(), "home", "run", 7)
        .unwrap()
        .unwrap()
        .stop
        .unwrap();
    stop.runner_memory = 11 << 30;
    assert_eq!(stop.recovery_memory(), 256 << 20);
    stop.runner_memory = 64 << 20;
    assert_eq!(stop.recovery_memory(), 64 << 20);
}
