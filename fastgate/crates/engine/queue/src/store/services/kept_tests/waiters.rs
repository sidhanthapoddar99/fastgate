//! A drain may outlive active borrowers and competing recovery claims.
use super::*;
use crate::store::services::Circles;

#[test]
fn kept_generation_detects_a_pin_abandoned_without_a_write_event() {
    use fastgate_base::fs::flock::FileLock;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    first.register_service("abandoned".into()).unwrap();
    let path = store.lease_path(first.run());
    let requester = first.registration();
    first.release().unwrap();
    let file = std::fs::File::open(&path).unwrap();
    let held = std::cell::Cell::new(Some(FileLock::exclusive(file).unwrap()));
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let reason = store
        .wait_for_service_return::<String>(
            &requester,
            ("other", "abandoned"),
            end,
            &|owner| {
                assert_eq!(*owner, requester);
                drop(store.admission().unwrap());
                Err("abandoned copy".into())
            },
            (
                &|| {
                    // An exit drops the lock without writing a new receipt.
                    drop(held.take());
                    false
                },
                Circles::Refused,
            ),
        )
        .unwrap_err();
    assert!(reason.contains("abandoned copy"), "{reason}");
}

#[test]
fn kept_generation_breaks_opposite_pin_order_before_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower_with_count(&store, "older", 2);
    let next = borrower_with_count(&store, "younger", 2);
    first.register_service("pin/x".into()).unwrap();
    next.register_service("pin/y".into()).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let why = store
        .wait_for_service_return::<String>(
            &next.registration(),
            ("pin/", "pin/x"),
            end,
            &|_| unreachable!(),
            (&|| false, Circles::Refused),
        )
        .unwrap_err();
    assert!(why.contains("conflicting"), "{why}");
    let looks = std::cell::Cell::new(0);
    let ended = store.wait_for_service_return::<String>(
        &next.registration(),
        ("pin/", "pin/x"),
        end,
        &|_| unreachable!(),
        (
            &|| {
                looks.set(looks.get() + 1);
                looks.get() > 3
            },
            Circles::Outwaited,
        ),
    );
    let why = ended.unwrap_err();
    assert!(looks.get() > 3 && !why.contains("conflicting"), "{why}");
    let peer = std::cell::Cell::new(Some(next));
    store
        .wait_for_service_return::<String>(
            &first.registration(),
            ("pin/", "pin/y"),
            end,
            &|_| unreachable!(),
            (
                &|| {
                    if let Some(peer) = peer.take() {
                        peer.change_service("pin/y", 1, Some("pin/y"), None)
                            .unwrap();
                    }
                    false
                },
                Circles::Refused,
            ),
        )
        .unwrap();
}

#[test]
fn kept_generation_allows_waiting_for_an_older_single_service_borrower() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let next = borrower(&store, "two");
    first.register_service("pin/x".into()).unwrap();
    next.register_service("pin/z".into()).unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let peer = std::cell::Cell::new(Some(first));
    store
        .wait_for_service_return::<String>(
            &next.registration(),
            ("pin/", "pin/x"),
            end,
            &|_| unreachable!(),
            (
                &|| {
                    if let Some(peer) = peer.take() {
                        peer.change_service("pin/x", 1, Some("pin/x"), None)
                            .unwrap();
                    }
                    false
                },
                Circles::Refused,
            ),
        )
        .unwrap();
}

#[test]
fn kept_generation_reads_a_single_registration_during_turnover() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let worker = borrower(&store, "owner");
    let service = worker.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("old")).unwrap();
    let old = service.registration().clone();
    drop(service);
    let guard = store.admission().unwrap();
    let (enter, entered) = std::sync::mpsc::channel();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let read = &store;
        s.spawn(move || {
            enter.send(()).unwrap();
            tx.send(read.registered_services()).unwrap();
        });
        entered.recv().unwrap();
        let early = rx.recv_timeout(Duration::from_millis(150));
        let mut record = store.registered_launch(&old).unwrap();
        record.external_services.clear();
        store.write_launch(&guard, &old.run, &record).unwrap();
        drop(guard);
        assert!(
            early.is_err(),
            "observed a retiring lease before its admission commit"
        );
        assert!(rx.recv().unwrap().unwrap().is_empty());
    });
}

#[test]
fn kept_generation_waiters_rescan_when_one_claims_the_retired_slice() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "initial");
    first.register_service("copy:A".into()).unwrap();
    let owner = first.registration();
    first.release().unwrap();
    let (claim, keys) = store.claim_service_recovery(&owner).unwrap().unwrap();
    // The second collector arrives after both stopped the same empty
    // slice, while the first holds the stop command open.
    let observed = store.after_service_slice(&owner).unwrap();
    assert!(observed.is_empty());
    assert!(store.claim_service_recovery(&owner).unwrap().is_none());
    let b = borrower(&store, "second");
    let c = borrower(&store, "third");
    let wait = |requester: Registration, signal: std::sync::mpsc::SyncSender<()>| {
        let signal = std::cell::Cell::new(Some(signal));
        store
            .wait_for_service_return::<String>(
                &requester,
                ("copy:", "copy:A"),
                std::time::Instant::now() + Duration::from_secs(30),
                &|_| panic!("duplicate stop"),
                (
                    &|| {
                        if let Some(sender) = signal.take() {
                            sender.send(()).unwrap();
                        }
                        false
                    },
                    Circles::Refused,
                ),
            )
            .unwrap();
    };
    std::thread::scope(|s| {
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        let first = tx.clone();
        let one = b.registration();
        let two = c.registration();
        s.spawn(move || wait(one, first));
        s.spawn(move || wait(two, tx));
        rx.recv().unwrap();
        rx.recv().unwrap();
        store.services_retired(&owner, &keys).unwrap();
        drop(claim);
        let guard = store.admission().unwrap();
        let scan = store.scan().unwrap();
        assert!(scan.dead.contains(&store.lease_path(&owner.run)));
        store.reclaim(&guard, &scan.dead).unwrap();
    });
    assert!(store.after_service_slice(&owner).unwrap().is_empty());
    let mut wrong = owner.clone();
    wrong.seq += 1;
    assert!(store.after_service_slice(&wrong).is_err());
    let successor = borrower(&store, "initial");
    successor.register_service("copy:B".into()).unwrap();
    assert!(store.after_service_slice(&owner).unwrap().is_empty());
    assert!(
        store
            .registered_launch(&successor.registration())
            .unwrap()
            .external_services
            .contains("copy:B")
    );
    successor.release().unwrap();
    b.release().unwrap();
    c.release().unwrap();
}
