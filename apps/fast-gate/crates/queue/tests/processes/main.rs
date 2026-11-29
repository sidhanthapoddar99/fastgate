//! The queue across real processes: each test plays several worktrees' runs as children of this
//! test binary, kills some with SIGKILL, and checks the queue carries on with no clean-up step.
//!
//! The tests run one at a time, because a lease's descriptor is inherited by every child this
//! process starts, and a child of one test must not hold another test's lease.

mod helper;

use fast_gate_diag::codes::queue as code;
use fast_gate_queue::{Class, Mark, RunId, TreeState, Wait};
use helper::{Mode, appears, await_file, kill9, queue, request, spawn, spawn_env};
use std::sync::Mutex;
use std::time::Duration;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// Not a test: the entry point of the helper child.
#[test]
fn helper() {
    helper::run_helper();
}

fn id(run: &str) -> RunId {
    RunId::new(run).expect("id")
}

#[test]
fn a_killed_holder_frees_its_lease() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut holder = spawn(dir.path(), Mode::Hold, "h", "p", Class::Suite, 6);
    await_file(dir.path(), "started-h");
    let d = q
        .admit(request("a", "q", Class::Suite, 1), Wait::No, &mut |_| {})
        .expect_err("the suite room is full");
    assert_eq!(d.code.id, code::WOULD_WAIT.id);
    kill9(&mut holder);
    let lease = q
        .admit(request("a", "q", Class::Suite, 6), Wait::No, &mut |_| {})
        .expect("the killed run's share is free again");
    assert_eq!(lease.threads(), 6);
    assert_eq!(q.store.tree(&id("h")).expect("tree"), TreeState::Exited);
}

#[test]
fn a_lease_lasts_until_its_last_descendant_exits() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut holder = spawn(dir.path(), Mode::HoldChild, "h", "p", Class::Suite, 6);
    let pid = await_file(dir.path(), "child-h");
    assert_eq!(holder.code(), Some(0));
    assert_eq!(q.store.tree(&id("h")).expect("tree"), TreeState::Running);
    let d = q
        .admit(request("a", "q", Class::Suite, 1), Wait::No, &mut |_| {})
        .expect_err("its child still holds the lease");
    assert_eq!(d.code.id, code::WOULD_WAIT.id);
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();
    assert!(killed.expect("kill runs").success());
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while q.store.tree(&id("h")).expect("tree") == TreeState::Running {
        assert!(
            std::time::Instant::now() < end,
            "the lease outlived its last process"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let lease = q.admit(request("a", "q", Class::Suite, 6), Wait::No, &mut |_| {});
    assert!(lease.is_ok(), "{lease:?}");
    assert_eq!(
        q.store.tree(&id("never")).expect("tree"),
        TreeState::Unknown
    );
}

#[test]
fn waiters_start_in_the_queues_order_as_room_frees() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut big = spawn(root, Mode::Hold, "big", "p", Class::Suite, 6);
    await_file(root, "started-big");
    let mut lane = spawn(root, Mode::Hold, "lane", "p", Class::Edit, 2);
    await_file(root, "started-lane");
    let mut suite = spawn(root, Mode::Wait, "suite", "q", Class::Suite, 6);
    let queued = queue(root).store.root().join("tickets/suite.json");
    while !queued.exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _edit = spawn(root, Mode::Hold, "edit", "r", Class::Edit, 2);
    assert!(
        !appears(root, "started-edit", Duration::from_millis(300)),
        "the machine is full"
    );
    kill9(&mut big);
    assert!(
        appears(root, "started-edit", Duration::from_secs(10)),
        "the edit loop goes first"
    );
    assert!(
        !appears(root, "started-suite", Duration::from_millis(500)),
        "the edit run took 2 of the 6 freed, so the suite's 6 do not fit"
    );
    kill9(&mut lane);
    assert!(appears(root, "started-suite", Duration::from_secs(10)));
    assert_eq!(suite.code(), Some(0));
}

#[test]
fn a_cancelled_waiter_leaves_with_exit_3() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let mut holder = spawn(root, Mode::Hold, "h", "p", Class::Suite, 6);
    await_file(root, "started-h");
    let mut waiter = spawn(root, Mode::Wait, "w", "q", Class::Suite, 6);
    while !q.store.root().join("tickets/w.json").exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    q.store.cancel(&id("w")).expect("cancel");
    assert_eq!(waiter.code(), Some(3));
    assert!(!q.store.root().join("tickets/w.json").exists());
    kill9(&mut holder);
}

#[test]
fn a_held_waiter_starts_only_once_released() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let mut holder = spawn(root, Mode::Hold, "h", "p", Class::Suite, 6);
    await_file(root, "started-h");
    let mut waiter = spawn(root, Mode::Wait, "w", "q", Class::Suite, 6);
    while !q.store.root().join("tickets/w.json").exists() {
        std::thread::sleep(Duration::from_millis(10));
    }
    q.store.hold(&Mark::Project("q".into())).expect("hold");
    kill9(&mut holder);
    assert!(
        !appears(root, "started-w", Duration::from_millis(500)),
        "held"
    );
    assert!(
        q.store
            .release(&Mark::Project("q".into()))
            .expect("release")
    );
    assert!(appears(root, "started-w", Duration::from_secs(10)));
    assert_eq!(waiter.code(), Some(0));
}

#[test]
fn a_killed_admission_lock_holder_blocks_nothing() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut holder = spawn(dir.path(), Mode::Admission, "lock", "p", Class::Suite, 1);
    await_file(dir.path(), "ready-lock");
    kill9(&mut holder);
    let lease = q.admit(request("a", "q", Class::Suite, 6), Wait::No, &mut |_| {});
    assert!(lease.is_ok(), "{lease:?}");
}

#[test]
fn a_live_entry_that_cannot_be_read_stops_admission() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let path = q.store.root().join("leases/bad.json");
    std::fs::write(&path, "{not json").expect("write");
    let file = std::fs::File::open(&path).expect("open");
    file.lock().expect("lock");
    let d = q
        .admit(request("a", "q", Class::Suite, 1), Wait::No, &mut |_| {})
        .expect_err("the room it holds is unknown");
    assert_eq!(d.code.id, code::UNREADABLE_ENTRY.id);
    drop(file);
    let lease = q.admit(request("a", "q", Class::Suite, 1), Wait::No, &mut |_| {});
    assert!(lease.is_ok(), "{lease:?}");
    assert!(!path.exists(), "the dead entry is set aside");
}

#[test]
fn a_run_inside_a_lease_takes_no_second_share() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let outer = q
        .admit(
            request("outer", "p", Class::Suite, 6),
            Wait::No,
            &mut |_| {},
        )
        .expect("the outer run");
    let env = [(fast_gate_queue::LEASE_ENV, "outer")];
    let mut inner = spawn_env(root, Mode::NoWait, "inner", "p", Class::Suite, 6, &env);
    assert_eq!(inner.code(), Some(11));
    let mut stranger = spawn(root, Mode::NoWait, "stranger", "p", Class::Suite, 6);
    assert_eq!(stranger.code(), Some(3));
    drop(outer);
    let mut stale = spawn_env(root, Mode::NoWait, "late", "p", Class::Suite, 6, &env);
    assert_eq!(
        stale.code(),
        Some(10),
        "a variable naming a lease this process does not hold is ignored"
    );
}
