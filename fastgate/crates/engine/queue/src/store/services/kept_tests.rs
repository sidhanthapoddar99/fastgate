//! A charged service outlives the worker, leaving its CPU and copy places free.
use super::*;
use fastgate_schedule::model::{self, Ticket};
use std::time::Duration;

const KEY: &str = "warm-mail";
const COST: u64 = 1 << 30;

fn borrower(store: &Store, name: &str) -> Lease {
    let mut ticket = Ticket::fixture(name, 2, COST * 3);
    ticket.ask.shared_memory.insert(KEY.into(), COST);
    ticket.ask.slots.insert(
        "copy".into(),
        model::Slot {
            count: 2,
            capacity: 3,
            per_thread: false,
        },
    );
    let guard = store.admission().unwrap();
    ticket.seq = store.next_seq(&guard).unwrap();
    let record = model::Lease::fixture(ticket, 2);
    let file = store.write_lease(&guard, &record).unwrap();
    drop(guard);
    let queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    let mut lease = Lease::held(&queue, record, file, Duration::ZERO, 1);
    lease.slice = Some(crate::scope::Slice::for_run(lease.run()));
    lease.reserve_external_memory(COST).unwrap();
    lease
}

#[test]
fn kept_generation_holds_only_its_own_memory_until_verified_release() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    charge.change(None, Some("release")).unwrap();
    drop(charge);
    let machine = model::Machine::fixed(8, 16 * COST, 16 * COST);
    let budget = model::Limits::fixture(1).budget(&machine).unwrap();
    let free = |l: &[fastgate_schedule::schedule::Live]| {
        fastgate_schedule::schedule::build_memory_room(&budget, &machine, l)
    };
    assert_eq!(free(&store.scan().unwrap().leases), free(&[]) - 3 * COST);
    first.release().unwrap();
    let scan = store.scan().unwrap();
    assert_eq!(scan.leases.len(), 1);
    let service = &scan.leases[0];
    assert_eq!(service.charged_threads(), 0);
    assert_eq!(service.charged(), COST);
    assert_eq!(free(&scan.leases), free(&[]) - COST);
    assert!(service.lease.ticket.ask.slots.is_empty());
    let owner = service.lease.ticket.registration();
    let (guard, handles) = store.claim_service_recovery(&owner).unwrap().unwrap();
    assert_eq!(handles, BTreeSet::from(["release".into()]));
    store.services_retired(&owner, &handles).unwrap();
    drop(guard);
    assert!(store.scan().unwrap().leases.is_empty());
}

#[test]
fn kept_generation_has_one_owner_and_recovers_by_exact_registration() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "one");
    let second = borrower(&store, "two");
    assert!(first.claim_kept_service("not-funded").is_err());
    let charge = first.claim_kept_service(KEY).unwrap().unwrap();
    assert!(second.claim_kept_service(KEY).unwrap().is_none());
    let initial = charge.registration().clone();
    charge.change(None, Some("intent")).unwrap();
    assert!(store.claim_service_recovery(&initial).unwrap().is_none());
    drop(charge);
    let peer = second.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(peer.registration(), &initial);
    assert_eq!(peer.initial(), Some("intent"));
    assert!(peer.change(Some("unknown"), None).is_err());
    peer.change(Some("intent"), Some("ready")).unwrap();
    peer.change(Some("ready"), None).unwrap();
    drop(peer);
    let again = first.claim_kept_service(KEY).unwrap().unwrap();
    assert_ne!(again.registration(), &initial);
    again.change(None, Some("next")).unwrap();
    drop(again);
    assert!(
        store
            .services_retired(&initial, &BTreeSet::from(["next".into()]))
            .is_err()
    );
    let peer = second.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(peer.initial(), Some("next"));
    peer.change(Some("next"), None).unwrap();
}
