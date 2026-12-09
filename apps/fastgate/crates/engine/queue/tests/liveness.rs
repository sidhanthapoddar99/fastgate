//! What frees a lease, read by every process that plans: only a lease known to be dead goes. A
//! lock, a launch record, a process group or a folder that cannot be read keeps it.

use fastgate_base::RunId;
use fastgate_base::amount::Amount;
use fastgate_queue::TreeState;
use fastgate_queue::machine::procs;
use fastgate_queue::store::{LaunchRecord, Stage};
use fastgate_queue::{Probe, Queue, Store};
use fastgate_schedule::Machine;
use fastgate_schedule::Wait;
use fastgate_schedule::{Ask, Cap, Class, Limits, Priority, Request};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn queue(dir: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        memory_floor: Amount::Count(GIB),
        disk_floor: Amount::Count(0),
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    q
}

fn request(run: &str, threads: u32) -> Request {
    Request {
        run: RunId::new(run).expect("id"),
        project: "p".into(),
        worktree: "/w".into(),
        target: "t".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: threads,
            threads_max: threads,
            memory: GIB,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: Cap::default(),
    }
}

/// A lease for `run` on disk that no one holds the lock of, with `record` as its launch record:
/// what a starter that died leaves.
fn orphan(q: &Queue, run: &str, threads: u32, record: &LaunchRecord) -> std::path::PathBuf {
    let lease = q
        .admit(request(run, threads), Wait::No, &mut |_| {})
        .expect("a lease");
    let path = q.store.lease_path(&RunId::new(run).expect("id"));
    let bytes = std::fs::read(&path).expect("the lease");
    lease.release().expect("release the orphan lease lock");
    std::fs::write(&path, bytes).expect("the lease again");
    // Every launch record the queue writes names the boot it was written on.
    let mut record = record.clone();
    record.boot_id = Some(
        fastgate_queue::store::boot_id()
            .expect("boot ID")
            .to_owned(),
    );
    let json = serde_json::to_vec(&record).expect("JSON");
    std::fs::write(path.with_extension("run"), json).expect("its launch record");
    path
}

#[test]
fn a_process_group_without_systemd_keeps_its_lease_until_it_ends() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .expect("sleep");
    let pid = child.id();
    let mut record = LaunchRecord::admitted();
    record.stage = Stage::Running;
    record.group = Some((pid, procs::start_of(pid).expect("a start time")));
    orphan(&q, "grp", 6, &record);
    let run = RunId::new("grp").expect("id");
    assert_eq!(q.store.tree(&run).expect("an answer"), TreeState::Running);
    let blocked = q
        .admit(request("next", 3), Wait::No, &mut |_| {})
        .expect_err("the group's lease holds its threads");
    assert_eq!(blocked.code.id, fastgate_diag::codes::queue::WOULD_WAIT.id);
    child.kill().expect("kill");
    child.wait().expect("reaped");
    assert_eq!(q.store.tree(&run).expect("an answer"), TreeState::Exited);
    q.admit(request("next", 3), Wait::No, &mut |_| {})
        .expect("its threads are free");
}

#[test]
fn a_missing_or_replaced_leases_folder_is_an_error_never_an_empty_queue() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let leases = q.store.root().join("leases");
    // Keep the original inode allocated when creating the replacement.
    std::fs::rename(&leases, dir.path().join("original-leases")).expect("move leases aside");
    assert!(
        q.store.scan().is_err(),
        "a missing folder is no empty queue"
    );
    assert!(
        Store::at(&dir.path().join("queue")).is_err(),
        "and is not made again"
    );
    std::fs::create_dir(&leases).expect("a new folder");
    assert!(
        q.store.scan().is_err(),
        "a replaced folder is not the one the queue opened"
    );
}

#[test]
fn a_record_that_names_another_run_or_cannot_be_opened_is_damaged_and_holds_everyone() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let lease = q
        .admit(request("real", 1), Wait::No, &mut |_| {})
        .expect("a lease");
    let leases = q.store.root().join("leases");
    let other = leases.join("other.json");
    std::fs::copy(leases.join("real.json"), &other).expect("a copy under another name");
    let held = std::fs::File::open(&other).expect("open");
    held.lock().expect("held");
    std::fs::create_dir(leases.join("odd.json")).expect("not a file");
    let scan = q.store.scan().expect("the scan carries on");
    let mut names: Vec<_> = scan.damaged.iter().map(|d| d.run.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["odd", "other"]);
    assert_eq!(
        scan.leases.len(),
        1,
        "the copy is not counted as a second lease of `real`"
    );
    drop(lease);
}

#[test]
fn a_previous_boot_lease_is_dead_even_if_its_slice_path_is_populated() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let slice = dir.path().join("app-fastgate_old.slice");
    std::fs::create_dir(&slice).expect("fixture slice");
    std::fs::write(slice.join("cgroup.events"), "populated 1\n").expect("running fixture");
    let run = RunId::new("old").expect("id");
    let mut record = LaunchRecord::admitted();
    record.stage = Stage::Running;
    record.slice = Some("app-fastgate_old.slice".to_owned());
    record.slice_dir = Some(slice);
    let lease = orphan(&q, run.as_str(), 6, &record);
    let mut data = serde_json::to_value(record).expect("record");
    data["boot_id"] = serde_json::json!("00000000-0000-0000-0000-000000000000");
    std::fs::write(lease.with_extension("run"), data.to_string()).expect("old boot");
    assert_eq!(q.store.tree(&run).expect("tree"), TreeState::Exited);
    q.admit(request("next", 6), Wait::No, &mut |_| {})
        .expect("the previous boot's grant is free");
    assert!(
        !q.store
            .root()
            .join("cleanup/app-fastgate_old.slice.json")
            .exists(),
        "an old boot's slice path is never queued for stop"
    );
}
