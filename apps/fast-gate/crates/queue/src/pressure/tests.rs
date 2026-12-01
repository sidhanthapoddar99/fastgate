use super::*;
use crate::machine::Machine;
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Wait};
use fast_gate_diag::codes::queue as code;

#[test]
fn a_live_read_only_tick_records_both_files_in_a_private_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let archive = Area::Queue.path(&home);
    std::fs::create_dir_all(&archive).unwrap();
    let store = Store::at(&dir.path().join("private")).unwrap();
    let boot = boot_id().unwrap();
    let signal = store.shared_root().join(SIGNAL);
    let history = history_path(&home);
    sample::Sampler::default().sample(&store, boot, &history, &signal);
    let trace = read(&home).unwrap().unwrap();
    let row = &trace.samples[0];
    let latest: Signal = serde_json::from_slice(
        &regular::read(&signal, files::SIGNAL_BYTES)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!((row.boot.as_str(), row.tick_ms), (boot, latest.tick_ms));
    assert_eq!(row.memory_available, latest.available);
    assert!(row.grants_complete);
    assert!(row.grants.is_empty());
    assert_eq!(row.stall, None);
}

#[test]
fn a_new_admission_waits_for_pressure_and_can_grant_after_relief() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let mut queue = Queue::new(
        store.clone(),
        Limits::from_config(&Default::default()).unwrap(),
    );
    queue.scopes = false;
    let available = (8 << 30) + (128 << 20);
    queue.probe = Probe::Fixed(Machine::fixed(16, 128 << 30, available));
    let request = Request {
        run: RunId::new("pressure-waiter").unwrap(),
        project: "fixture".into(),
        worktree: dir.path().to_owned(),
        target: "check".into(),
        class: Class::Edit,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 1 << 20,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        checkout_cap: Cap::default(),
    };
    test_signal(&store, available, Phase::Holding);
    let error = queue
        .admit(request.clone(), Wait::No, &mut |_| {})
        .unwrap_err();
    assert_eq!(error.code.id, code::WOULD_WAIT.id);
    assert!(error.cause.contains("new starts held"), "{error:?}");
    assert!(store.state(&request.run).unwrap().is_none());

    test_signal(&store, available, Phase::Clear);
    let lease = queue.admit(request, Wait::No, &mut |_| {}).unwrap();
    assert_eq!(lease.memory(), 1 << 20);
}
