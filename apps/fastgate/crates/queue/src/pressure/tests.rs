use super::*;
use crate::machine::Machine;
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Wait};
use fastgate_diag::codes::queue as code;

#[test]
fn a_live_read_only_tick_records_both_files_in_a_private_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let archive = Area::Queue.path(&home);
    std::fs::create_dir_all(&archive).unwrap();
    let runtime = dir.path().join("runtime");
    std::fs::create_dir(&runtime).unwrap();
    let store = Store::at(&dir.path().join("private")).unwrap();
    let limits = Limits::from_config(&Default::default()).unwrap();
    let boot = boot_id().unwrap();
    let history = history_path(&home);
    sample::Sampler::resume(&runtime, boot, boot_ms())
        .sample(&store, limits, boot, &runtime, &history);
    let trace = read(&home).unwrap().unwrap();
    let row = &trace.samples[0];
    let latest: sample::Checkpoint = serde_json::from_slice(
        &regular::read(&runtime.join(CHECKPOINT), files::SIGNAL_BYTES)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(row.boot, boot);
    assert!(latest.signal.is_none(), "no delta on the cold tick");
    assert!(runtime.join(OVERVIEW).is_file());
    assert!(row.grants_complete);
    assert!(row.grants.is_empty());
    assert_eq!(row.stall, None);
}

#[test]
fn normal_starts_have_no_pressure_hold_path_pending_calibration() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("private")).unwrap();
    test_signal(&store, 8 << 30, Phase::Holding);
    assert!(store.pressure_signal_path(false).is_none());
}

#[test]
fn a_starter_inside_an_owned_slice_cannot_contend() {
    let group = fastgate_exec::process::scope::name::component('q', "fixture");
    let path = PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/app-{group}.slice/editor.scope"
    ));
    assert!(!outside_managed(&path));
    assert!(outside_managed(Path::new(
        "/sys/fs/cgroup/user.slice/editor.scope"
    )));
}

#[test]
fn a_new_admission_waits_for_pressure_and_can_grant_after_relief() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let mut queue = Queue::new(
        store.clone(),
        Limits::from_config(&Default::default()).unwrap(),
    );
    queue.limits.disk_floor = fastgate_workspace::config::amount::Amount::Count(0);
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
        expected_ms: None,
        memory_estimate: None,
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
