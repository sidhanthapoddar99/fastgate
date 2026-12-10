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

/// A process group whose leader, its launcher, has exited and been reaped while one `sleep` still
/// runs in it, as a launcher killed with SIGKILL leaves it, and the launch record naming both.
/// Gives the record and the running member's ID.
fn abandoned_group(dir: &Path) -> (LaunchRecord, u32) {
    let file = dir.join("member");
    let mut leader = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 30 & echo $! > \"$1\"", "orphan"])
        .arg(&file)
        .process_group(0)
        .spawn()
        .expect("the launcher");
    let pid = leader.id();
    let start = procs::start_of(pid).expect("its start");
    assert!(leader.wait().expect("it exits").success());
    let end = std::time::Instant::now() + Duration::from_secs(5);
    let member = loop {
        if let Some(pid) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        {
            break pid;
        }
        assert!(std::time::Instant::now() < end, "the member wrote its ID");
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut record = LaunchRecord::admitted();
    record.stage = Stage::Running;
    record.registered = None;
    record.group = Some((pid, start));
    record.supervisor = Some((pid, start));
    (record, member)
}

/// Whether `pid` runs: it exists and is no zombie.
fn runs(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .and_then(|(_, rest)| rest.trim_start().chars().next())
            .is_some_and(|state| !matches!(state, 'Z' | 'X'))
    })
}

#[test]
fn a_lease_whose_lock_is_held_is_never_swept_even_when_its_launcher_is_dead() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let (mut record, member) = abandoned_group(dir.path());
    let held = q
        .admit(request("held", 6), Wait::No, &mut |_| {})
        .expect("a lease");
    let run = RunId::new("held").expect("id");
    record.boot_id = Some(
        fastgate_queue::store::boot_id()
            .expect("boot ID")
            .to_owned(),
    );
    // The dead launcher's ledger names itself and its member, as its witness would have, which
    // ties its process group to the run once its leader is gone.
    record.ack = Some("held+fixture.ack".into());
    let members = q.store.root().join("launch/held+fixture.members");
    std::fs::create_dir_all(&members).expect("the ledger's folder");
    let ledger = serde_json::json!({
        "boot_id": fastgate_queue::store::boot_id().expect("boot ID"),
        "members": {member.to_string(): procs::start_of(member).expect("its start")},
        "launcher": record.group.expect("the launcher"),
    });
    std::fs::write(members.join("members.json"), ledger.to_string()).expect("the ledger");
    let launch = q.store.lease_path(&run).with_extension("run");
    std::fs::write(&launch, serde_json::to_vec(&record).expect("JSON")).expect("its record");
    let claim = q.store.root().join("cleanup/held.orphan");
    for _ in 0..3 {
        let blocked = q
            .admit(request("next", 3), Wait::No, &mut |_| {})
            .expect_err("the held lease keeps its threads");
        assert_eq!(blocked.code.id, fastgate_diag::codes::queue::WOULD_WAIT.id);
        assert!(!claim.exists(), "a locked lease was claimed");
        assert!(runs(member), "a locked lease's tree was touched");
    }
    // Once its lock is free, the same lease is claimed and its tree ended.
    held.release().expect("release the lock");
    let _next = q
        .admit(
            request("next", 3),
            Wait::Until(std::time::Instant::now() + Duration::from_secs(20)),
            &mut |_| {},
        )
        .expect("the room comes back once the tree is gone");
    assert!(!runs(member), "the room came back while the tree ran");
    assert!(!claim.exists(), "the claim is cleared");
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

/// A lease whose slice cannot be read is never taken for an ended one: the admission scan shows it
/// damaged with the reason, which holds every other run, and each later scan reads the slice
/// again, so once it reads empty the lease's room is free.
#[test]
fn an_unreadable_slice_is_damaged_at_every_scan_until_it_reads_again() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let slice = dir.path().join("app-fastgate_blind.slice");
    std::fs::create_dir(&slice).expect("fixture slice");
    // A folder where the events file should be cannot be read as one.
    std::fs::create_dir(slice.join("cgroup.events")).expect("unreadable events");
    let mut record = LaunchRecord::admitted();
    record.stage = Stage::Running;
    record.slice = Some("app-fastgate_blind.slice".to_owned());
    record.slice_dir = Some(slice.clone());
    orphan(&q, "blind", 6, &record);
    for _ in 0..2 {
        let scan = q.store.scan().expect("the scan carries on");
        let blind: Vec<_> = scan
            .damaged
            .iter()
            .filter(|d| d.run.as_str() == "blind")
            .collect();
        assert_eq!(blind.len(), 1, "{:?}", scan.damaged);
        assert!(
            format!("{:?}", blind[0]).contains("cgroup.events"),
            "the reason names what could not be read: {:?}",
            blind[0]
        );
        q.admit(request("next", 1), Wait::No, &mut |_| {})
            .expect_err("an unreadable lease holds everyone");
    }
    std::fs::remove_dir(slice.join("cgroup.events")).expect("readable again");
    std::fs::write(slice.join("cgroup.events"), "populated 0\n").expect("empty");
    let scan = q.store.scan().expect("a scan");
    assert!(
        scan.damaged.iter().all(|d| d.run.as_str() != "blind"),
        "{:?}",
        scan.damaged
    );
    q.admit(request("next", 6), Wait::No, &mut |_| {})
        .expect("the slice reads empty, so its room is free");
}
