use super::*;
use crate::commands::resources::Grant;
use fastgate_resources::{Journal, Pin};
use fastgate_run::session::ResourceGrant;
#[test]
fn warm_copy_places_stay_pinned_until_their_owning_receipts_retire() {
    let (dir, loaded, mut queue) = fixture("per-worker", 2, 3);
    if !Store::uses_private_fixture() {
        let key = fastgate_base::env::PRIVATE_QUEUE_ENV;
        assert!(std::env::var_os(key).is_none());
        let status=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","commands::resources::funding::tests::warm::pins::warm_copy_places_stay_pinned_until_their_owning_receipts_retire","--nocapture"])
            .env(key,dir.path()).status().unwrap();
        assert!(status.success());
        return;
    }
    queue.scopes = true;
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    let ask = request(&loaded, &queue, "pins", &["a"]);
    let id = ask.ask.shared_memory.keys().next().unwrap().clone();
    let mut lease = queue.admit(ask, Wait::No, &mut |_| {}).unwrap();
    lease.reserve_external_memory(1 << 30).unwrap();
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: dir.path().join("home"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    let project = fastgate_store::ProjectId::explicit("p").unwrap();
    let grant = Grant::new(&loaded, &home, &project, Some((&lease, None)));
    let (recorded, b) = leave_pin(&grant, id);
    let receipt = recorded.encode().unwrap();
    let mut third = request(&loaded, &queue, "third", &["a"]);
    third.ask.slots.values_mut().next().unwrap().count = 1;
    let mut waiting = queue.admit(third, Wait::No, &mut |_| {}).unwrap();
    waiting.reserve_external_memory(1 << 30).unwrap();
    let third = Grant::new(&loaded, &home, &project, Some((&waiting, None)));
    {
        let guard = third.kept("store", 1 << 30).unwrap().unwrap();
        let released = std::cell::Cell::new(false);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let _ = guard.wait_for_pins(until, &|| {
            released.set(grant.kept("store", 1 << 30).unwrap().is_some());
            true
        });
        assert!(released.get(), "waiting on a pin held the generation lock");
    }
    drop(third);
    waiting.release().unwrap();
    let registration = lease.registration();
    drop(grant);
    lease.release().unwrap();
    let mut peer = request(&loaded, &queue, "peer", &["a"]);
    assert!(queue.admit(peer.clone(), Wait::No, &mut |_| {}).is_err());
    peer.ask.slots.values_mut().next().unwrap().count = 1;
    let mut next = queue.admit(peer, Wait::No, &mut |_| {}).unwrap();
    next.reserve_external_memory(1 << 30).unwrap();
    let second = Grant::new(&loaded, &home, &project, Some((&next, None)));
    let holder = second.kept("store", 1 << 30).unwrap().unwrap();
    assert!(holder.pinned().unwrap());
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let until = std::time::Instant::now() + std::time::Duration::from_millis(100);
    let result = second.wait_kept("store", 1 << 30, until, Some(&cancel));
    assert!(result.unwrap_err().contains("cancelled"));
    assert_eq!(holder.initial().unwrap().token, recorded.token);
    let (lock, handles) = queue
        .store
        .claim_service_recovery(&registration)
        .unwrap()
        .unwrap();
    let mut stale = second.owner("command/1").unwrap().intent("store", 1 << 30);
    stale.pin = Some(Pin::for_service(&recorded).unwrap());
    assert_eq!(handles, std::collections::BTreeSet::from([b]));
    queue
        .store
        .services_retired(&registration, &handles)
        .unwrap();
    drop(lock);
    assert!(!holder.pinned().unwrap());
    let other = holder.owner().intent("store", 1 << 30).encode().unwrap();
    assert!(holder.change(Some(&receipt), Some(&other)).is_err());
    holder.change(Some(&receipt), None).unwrap();
    assert!(
        holder
            .pin(&stale.encode().unwrap())
            .unwrap_err()
            .contains("missing prepared service receipt")
    );
    drop(holder);
    drop(second);
    next.release().unwrap();
    queue
        .admit(
            request(&loaded, &queue, "again", &["a"]),
            Wait::No,
            &mut |_| {},
        )
        .unwrap()
        .release()
        .unwrap();
}

fn leave_pin(grant: &Grant<'_>, id: String) -> (fastgate_resources::Entry, String) {
    let service = grant.kept("store", 1 << 30).unwrap().unwrap();
    let mut recorded = service.owner().intent("store", 1 << 30);
    assert_eq!(recorded.owner.run, id);
    recorded.stop = Some(fastgate_resources::Stop {
        folder: (1, 2),
        data: (1, 3),
        order: 0,
        runner_memory: 128 << 20,
        cleanup_scope: None,
        retried: false,
        phase: fastgate_resources::Phase::Ready {
            digest: "0".repeat(64),
        },
    });
    recorded.kept = Some(fastgate_resources::Prepared {
        port: "1".into(),
        proof: Some("ready".into()),
        releasing: false,
    });
    let receipt = recorded.encode().unwrap();
    service.change(None, Some(&receipt)).unwrap();
    assert!(!service.pinned().unwrap());
    let owner = grant.owner("command/1").unwrap();
    let create = || {
        let mut entry = owner.intent("store", 1 << 30);
        entry.pin = Some(Pin::for_service(&recorded).unwrap());
        entry.encode().unwrap()
    };
    let a = create();
    let b = create();
    assert!(grant.change(None, Some(&a)).is_err());
    assert!(
        service
            .pin(&a.replace(recorded.token.as_str(), "stale"))
            .is_err()
    );
    service.pin(&a).unwrap();
    service.pin(&b).unwrap();
    assert!(grant.change(Some(&a), Some(&b)).is_err());
    assert!(service.pin(&create()).is_err());
    assert!(service.change(Some(&receipt), None).is_err());
    let wrong = a.replace("\"store\"", "\"unfunded\"");
    assert!(grant.change(Some(&a), Some(&wrong)).is_err());
    assert!(
        grant
            .change(
                None,
                Some(&owner.intent("other", 1 << 30).encode().unwrap())
            )
            .is_err()
    );
    grant.change(Some(&a), None).unwrap();
    (recorded, b)
}
