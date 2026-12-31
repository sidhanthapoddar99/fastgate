//! A measurable local service starts with room to grow (a quarter of machine memory, 3 to 6 GiB)
//! while reserving 3 GiB until ten runs teach the queue a smaller reservation.
use super::files::linux::KEPT;
use super::files::{COMMAND, project, read};
use super::*;
use fastgate_base::RunId;
use fastgate_base::env::{HOME_ENV, PRIVATE_QUEUE_ENV};
use fastgate_queue::{Probe, Queue, Store, TEST_MACHINE_ENV};
use fastgate_schedule::{Ask, Class, Limits, Machine, Request, Wait};
use std::path::Path;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
const MEASURABLE: &str =
    "request: { DB: name }, run: ['true'], ready: ['true'], cleanup: ['true'], reads: []";

fn in_machine(test: &str, memory: &str) -> bool {
    if Store::uses_private_fixture() {
        fastgate_store::Home::open(&fastgate_store::locate().unwrap()).unwrap();
        return true;
    }
    let own = tempfile::tempdir().unwrap();
    let name = format!("commands::resources::funding::tests::grow::{test}");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture"])
        .env(PRIVATE_QUEUE_ENV, own.path())
        .env(HOME_ENV, own.path().join("home"))
        .env(TEST_MACHINE_ENV, format!("cpu=16 memory={memory}"))
        .status();
    assert!(status.unwrap().success(), "{test} failed on {memory}");
    false
}

fn setup(root: &Path, service: &str, container_memory: Option<&str>) -> Loaded {
    let checks: [(&str, &[&str]); 1] = [("a", &["db"])];
    let loaded = project(root, "1GiB", &[("db", service)], (COMMAND, &checks));
    let home_cfg = match container_memory {
        Some(val) => format!("resources: {{ container-memory: {val} }}\n"),
        None => "{}\n".into(),
    };
    std::fs::write(root.join("home/fastgate.yaml"), home_cfg).unwrap();
    let _ = loaded;
    read(root)
}

fn make_request(loaded: &Loaded, queue: &Queue, project_id: &str, id: &str) -> Request {
    let mut req = Request {
        run: RunId::new(id).unwrap(),
        worktree: loaded.root.clone(),
        project: project_id.into(),
        target: "test".into(),
        class: Class::Suite,
        ask: Ask::resources(2, GIB),
        cap: Default::default(),
        expected_ms: None,
        pace: None,
        builds: None,
        checkout_cap: Default::default(),
    };
    let selected = ["api.a".to_owned()];
    load_service_memory(loaded, &selected, None, &queue.store, project_id);
    Budget::selected(loaded, &selected, None)
        .unwrap()
        .require(loaded, &mut req, queue)
        .unwrap();
    req
}

#[test]
fn measurable_service_on_64_gib_starts_at_6_and_reserves_3() {
    if !in_machine(
        "measurable_service_on_64_gib_starts_at_6_and_reserves_3",
        "64GiB",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup(dir.path(), MEASURABLE, None);
    let store = Store::at(&dir.path().join("queue")).unwrap();
    load_service_memory(&loaded, &["api.a".into()], None, &store, "p");
    assert_eq!(loaded.resource_memory("store.db"), 6 * GIB);
    assert_eq!(loaded.resource_charge("store.db"), 3 * GIB);
}

#[test]
fn measurable_service_on_16_gib_starts_at_4_and_reserves_3() {
    if !in_machine(
        "measurable_service_on_16_gib_starts_at_4_and_reserves_3",
        "16GiB",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup(dir.path(), MEASURABLE, None);
    let store = Store::at(&dir.path().join("queue")).unwrap();
    load_service_memory(&loaded, &["api.a".into()], None, &store, "p");
    assert_eq!(loaded.resource_memory("store.db"), 4 * GIB);
    assert_eq!(loaded.resource_charge("store.db"), 3 * GIB);
}

#[test]
fn measurable_service_on_8_gib_starts_at_3_and_reserves_3() {
    if !in_machine(
        "measurable_service_on_8_gib_starts_at_3_and_reserves_3",
        "8GiB",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let loaded = setup(dir.path(), MEASURABLE, None);
    let store = Store::at(&dir.path().join("queue")).unwrap();
    load_service_memory(&loaded, &["api.a".into()], None, &store, "p");
    assert_eq!(loaded.resource_memory("store.db"), 3 * GIB);
    assert_eq!(loaded.resource_charge("store.db"), 3 * GIB);
}

#[test]
fn two_checkouts_start_servers_concurrently_where_3_gib_each_fit_and_6_do_not() {
    if !in_machine(
        "two_checkouts_start_servers_concurrently_where_3_gib_each_fit_and_6_do_not",
        "64GiB",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let first_root = dir.path().join("one");
    let second_root = dir.path().join("two");
    let first = setup(&first_root, MEASURABLE, None);
    let second = setup(&second_root, MEASURABLE, None);
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let mut queue = Queue::new(store, Limits::test_defaults());
    queue.scopes = true;
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    queue.cgroups.clear();
    // 10 GiB above reserve/floor: two runs of (1 GiB runner + 3 GiB server = 4 GiB) fit;
    // two runs of (1 GiB runner + 6 GiB server = 7 GiB) do not.
    queue.probe = Probe::Fixed(Machine::fixed(16, 12 * GIB, 12 * GIB));

    let req1 = make_request(&first, &queue, "p1", "one");
    assert_eq!(first.resource_memory("store.db"), 6 * GIB);
    assert_eq!(req1.ask.memory, 4 * GIB);
    let id1 = req1.ask.shared_memory.keys().next().unwrap().clone();
    let mut lease1 = queue.admit(req1, Wait::No, &mut |_| {}).unwrap();
    lease1.reserve_external_memory(3 * GIB).unwrap();
    let kept1 = lease1.claim_kept_service(&id1).unwrap().unwrap();
    kept1.change(None, Some("starting")).unwrap();

    let req2 = make_request(&second, &queue, "p2", "two");
    assert_eq!(second.resource_memory("store.db"), 6 * GIB);
    assert_eq!(req2.ask.memory, 4 * GIB);
    let lease2 = queue.admit(req2, Wait::No, &mut |_| {}).unwrap();

    // A worker inheriting the lease sees the same 6 GiB limit and 3 GiB reservation.
    let worker = read(&first_root);
    inherit(&worker, &lease1);
    load_service_memory(&worker, &["api.a".into()], None, lease1.store(), "p1");
    assert_eq!(worker.resource_memory("store.db"), 6 * GIB);
    assert_eq!(worker.resource_charge("store.db"), 3 * GIB);

    drop(kept1);
    lease2.release().unwrap();
    lease1.release().unwrap();
}

#[test]
fn a_kill_at_6_gib_on_64_gib_gives_12_gib_and_reserves_all_until_ten_runs() {
    if !in_machine(
        "a_kill_at_6_gib_on_64_gib_gives_12_gib_and_reserves_all_until_ten_runs",
        "64GiB",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let raised = store
        .record_service_kill("p", "store.db", 6 * GIB, 64 * GIB)
        .unwrap();
    assert_eq!(raised, 12 * GIB);

    let loaded = setup(dir.path(), MEASURABLE, None);
    load_service_memory(&loaded, &["api.a".into()], None, &store, "p");
    assert_eq!(loaded.resource_memory("store.db"), 12 * GIB);
    assert_eq!(loaded.resource_charge("store.db"), 12 * GIB);

    let folder = fastgate_queue::history::of_project(&dir.path().join("queue"), "p");
    let file = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .map(|f| f.path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let write_uses = |uses: u8| {
        let data = serde_json::json!({
            "format": 1,
            "stopped_at": 6 * GIB,
            "was_stopped": true,
            "runs": [],
            "service": { "uses": uses, "days": { "1": 400 * MIB } }
        });
        std::fs::write(&file, data.to_string()).unwrap();
    };
    write_uses(9);
    let nine = read(dir.path());
    load_service_memory(&nine, &["api.a".into()], None, &store, "p");
    assert_eq!(nine.resource_memory("store.db"), 12 * GIB);
    assert_eq!(nine.resource_charge("store.db"), 12 * GIB);

    write_uses(10);
    let ten = read(dir.path());
    load_service_memory(&ten, &["api.a".into()], None, &store, "p");
    assert_eq!(ten.resource_memory("store.db"), 12 * GIB);
    assert_eq!(ten.resource_charge("store.db"), 500 * MIB);
}

#[test]
fn explicit_memory_and_unmeasurable_service_stay_unchanged() {
    if !in_machine(
        "explicit_memory_and_unmeasurable_service_stay_unchanged",
        "64GiB",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();

    let explicit = setup(&dir.path().join("explicit"), MEASURABLE, Some("2GiB"));
    load_service_memory(&explicit, &["api.a".into()], None, &store, "p");
    assert_eq!(explicit.resource_memory("store.db"), 2 * GIB);
    assert_eq!(explicit.resource_charge("store.db"), 2 * GIB);

    let unnamed = setup(&dir.path().join("unnamed"), KEPT, None);
    load_service_memory(&unnamed, &["api.a".into()], None, &store, "p");
    assert_eq!(unnamed.resource_memory("store.db"), 3 * GIB);
    assert_eq!(unnamed.resource_charge("store.db"), 3 * GIB);
}

#[test]
fn non_measuring_host_and_skipped_cases_never_probe_machine_memory() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(&dir.path().join("queue")).unwrap();
    let panic_probe = || -> Option<u64> { panic!("machine memory should not be probed") };

    // On a host that cannot measure container memory (macOS): 3 GiB and 3 GiB, no probe.
    let macos = setup(&dir.path().join("macos"), MEASURABLE, None);
    load_service_memory_with(
        &macos,
        &["api.a".into()],
        None,
        &store,
        "p",
        false,
        panic_probe,
    );
    assert_eq!(macos.resource_memory("store.db"), 3 * GIB);
    assert_eq!(macos.resource_charge("store.db"), 3 * GIB);

    // Explicit container-memory: 2 GiB and 2 GiB, no probe.
    let explicit = setup(&dir.path().join("explicit"), MEASURABLE, Some("2GiB"));
    load_service_memory_with(
        &explicit,
        &["api.a".into()],
        None,
        &store,
        "p",
        true,
        panic_probe,
    );
    assert_eq!(explicit.resource_memory("store.db"), 2 * GIB);
    assert_eq!(explicit.resource_charge("store.db"), 2 * GIB);

    // Without a name request: 3 GiB and 3 GiB, no probe.
    let unnamed = setup(&dir.path().join("unnamed"), KEPT, None);
    load_service_memory_with(
        &unnamed,
        &["api.a".into()],
        None,
        &store,
        "p",
        true,
        panic_probe,
    );
    assert_eq!(unnamed.resource_memory("store.db"), 3 * GIB);
    assert_eq!(unnamed.resource_charge("store.db"), 3 * GIB);
}
