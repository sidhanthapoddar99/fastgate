//! Durable allowances across handoffs, cleanup and interrupted runs.
use super::*;

#[test]
fn an_ended_borrower_only_holds_the_service_until_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "stuck");
    let owner = first.registration();
    first.register_service("copy".to_owned()).unwrap();
    let mut record = store.registered_launch(&owner).unwrap();
    record.external_memory = std::num::NonZeroU64::new(COST);
    let write = |record: &super::LaunchRecord| {
        let lock = store.admission().unwrap();
        store.write_launch(&lock, &owner.run, record).unwrap();
    };
    let charged = || store.scan_leases().unwrap().leases[0].charged();
    write(&record);
    assert_eq!(charged(), 3 * COST);
    record.stage = crate::store::Stage::Ended;
    write(&record);
    drop(first);
    assert_eq!(charged(), COST);
    store
        .services_retired(&owner, &BTreeSet::from(["copy".into()]))
        .unwrap();
    assert!(store.scan_leases().unwrap().leases.is_empty());
}

#[test]
fn a_learned_borrower_adopts_a_legacy_service() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let old = borrower(&store, "prior");
    let service = old.claim_kept_service(KEY).unwrap().unwrap();
    let owner = service.registration().clone();
    service.change(None, Some("ready")).unwrap();
    drop(service);
    let new = borrower_at(&store, "current", 1, Some(COST / 4));
    let taken = new.claim_kept_service(KEY).unwrap().unwrap();
    assert_eq!(taken.registration(), &owner);
    assert_eq!(taken.initial(), Some("ready"));
}

#[test]
fn a_legacy_reader_sees_the_hard_limit_for_a_learned_service() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let new = borrower_at(&store, "current", 1, Some(COST / 4));
    let service = new.claim_kept_service(KEY).unwrap().unwrap();
    service.change(None, Some("ready")).unwrap();
    let path = store.lease_path(&service.registration().run);
    let disk = store.read_lease(&path).unwrap().unwrap();
    assert_eq!(disk.grant.memory, COST);
    assert_eq!(disk.ticket.ask.shared_memory[KEY], COST);
    drop(service);
    let old = borrower(&store, "prior");
    assert_eq!(
        old.claim_kept_service(KEY).unwrap().unwrap().initial(),
        Some("ready")
    );
}

#[test]
fn an_abandoned_copy_can_be_cleaned_after_a_reboot() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "before");
    first.register_service("copy".into()).unwrap();
    let owner = first.registration();
    let mut record = store.registered_launch(&owner).unwrap();
    record.external_memory = std::num::NonZeroU64::new(COST);
    record.boot_id = Some("previous-boot".into());
    record.stage = crate::store::Stage::Running;
    std::fs::write(
        store.launch_path(&owner.run),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    drop(first);
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    let mut queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = crate::Probe::Fixed(model::Machine::fixed(8, 8 * COST, 8 * COST));
    let helper = queue
        .admit_service_cleanup(&owner, COST / 4, "marker".into(), dir.path(), dir.path())
        .unwrap();
    store
        .authorize_service_stop(
            &owner,
            "copy",
            Some(&helper.registration()),
            None,
            &mut || Ok(()),
        )
        .unwrap();
    helper.release().unwrap();
}

#[test]
fn a_crashed_borrower_returns_memory_only_after_its_slice_empties() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let first = borrower(&store, "crash");
    first.register_service("copy".into()).unwrap();
    let owner = first.registration();
    let mut record = store.registered_launch(&owner).unwrap();
    let slice = dir.path().join("app-qcrash.slice");
    std::fs::create_dir(&slice).unwrap();
    let events = slice.join("cgroup.events");
    std::fs::write(&events, "populated 0\n").unwrap();
    record.external_memory = std::num::NonZeroU64::new(COST);
    record.stage = crate::store::Stage::Running;
    record.slice = Some("app-qcrash.slice".into());
    record.slice_dir = Some(slice);
    record.scope = Some("lcrash.scope".into());
    record.ack = Some("crash+abc.ack".into());
    store
        .write_launch(&store.admission().unwrap(), &owner.run, &record)
        .unwrap();
    let charged = || store.scan_leases().unwrap().leases[0].charged();
    assert_eq!(charged(), 3 * COST);
    std::fs::write(&events, "populated 1\n").unwrap();
    drop(first);
    assert_eq!(charged(), 3 * COST);
    std::fs::write(&events, "populated 0\n").unwrap();
    assert_eq!(store.launch_presence(&record), Presence::Absent);
    assert_eq!(charged(), COST);
    let queue = crate::Queue::new(store.clone(), model::Limits::fixture(1));
    assert!(queue.snapshot().unwrap().running[0].cleanup_pending);
    assert!(
        queue
            .cancel(&owner.run)
            .unwrap_err()
            .cause
            .contains("fastgate resources gc")
    );
    let (_guard, _) = store.claim_service_recovery(&owner).unwrap().unwrap();
    store.identify_service(&owner, "copy", "stuck").unwrap();
    assert_eq!(charged(), COST);
    assert_eq!(
        store.registered_launch(&owner).unwrap().stage,
        crate::store::Stage::Ended
    );
}

#[test]
fn a_manual_limit_takes_effect_on_the_same_generation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path()).unwrap();
    let mut receipt = None;
    for (run, charge) in [("learned", COST / 4), ("fixed", COST), ("again", COST / 4)] {
        let owner = borrower_at(&store, run, 1, Some(charge));
        let service = owner.claim_kept_service(KEY).unwrap().unwrap();
        service.change(receipt, Some(run)).unwrap();
        receipt = Some(run);
        let scan = store.scan_leases().unwrap();
        let kept = &scan
            .leases
            .iter()
            .find(|live| live.lease.kept_service())
            .unwrap()
            .lease;
        assert_eq!(kept.ticket.ask.services[KEY].fixed, charge == COST, "{run}");
    }
}
