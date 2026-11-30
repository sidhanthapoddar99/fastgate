//! The queue across real processes: each test plays several worktrees' runs as children of this
//! test binary, kills some with SIGKILL, and checks the queue carries on with no clean-up step.
//!
//! The tests run one at a time, so each test's children see only its own queue's load.

mod floor;
mod helper;
mod nested;
mod supervise;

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
fn an_interrupt_at_an_inherited_payload_gate_never_starts_the_payload() {
    use fast_gate_queue::Ended;
    use rustix::process::{Signal, pidfd_send_signal};

    let _one = serial();
    let dir = tempfile::tempdir().expect("fixture");
    let q = queue(dir.path());
    let mut parent = q
        .admit(
            request("parent-interrupt", "p", Class::Suite, 2),
            Wait::No,
            &mut |_| {},
        )
        .expect("enclosing lease");
    let (args, environment) = helper::helper_command(
        dir.path(),
        Mode::InterruptAtGate,
        "nested-interrupt",
        "p",
        Class::Suite,
        1,
    );
    let fast_gate_queue::Launch::Started(started) = parent
        .launch(&args, |cmd| {
            cmd.envs(environment);
        })
        .expect("start inner foreground process")
    else {
        panic!("the enclosing run should start");
    };
    let (pid, birth) = helper::command_identity(&started);
    await_file(dir.path(), "gate-paused");
    assert!(
        pin_receipt_process(pid, birth + 1).is_err(),
        "a stale receipt must refuse to signal the process at that PID"
    );
    let pin = pin_receipt_process(pid, birth).expect("pin the recorded foreground child");
    pidfd_send_signal(&pin, Signal::INT).expect("interrupt only the inherited foreground");
    std::fs::write(dir.path().join("gate-release"), "").expect("release the payload helper");

    let done = started.wait().expect("the enclosing run settled");
    assert!(matches!(done.ended, Ended::Exited(status) if status.code() == Some(130)));
    assert!(dir.path().join("inherited-not-run").exists());
    assert!(!dir.path().join("unexpected-payload").exists());
}

fn pin_receipt_process(pid: u32, birth: u64) -> Result<rustix::fd::OwnedFd, String> {
    use fast_gate_queue::machine::procs;

    let pin = procs::pin(pid)?;
    // Read the birth tick after opening the pidfd. If the process exits after the read, the
    // descriptor still names only the exited process.
    if birth == 0 || !procs::same_process(pid, birth) {
        return Err(format!("process {pid} no longer matches the start receipt"));
    }
    Ok(pin)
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
    // An empty owned slice keeps the full grant until the admission sweep proves unlink.
    let _lease = loop {
        match q.admit(request("a", "q", Class::Suite, 6), Wait::No, &mut |_| {}) {
            Ok(lease) => break lease,
            Err(d) => {
                assert_eq!(d.code.id, code::WOULD_WAIT.id);
                assert!(
                    std::time::Instant::now() < end,
                    "cleanup did not release the grant"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    assert_eq!(q.store.tree(&id("h")).expect("tree"), TreeState::Exited);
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
fn a_live_lease_that_cannot_be_read_holds_every_waiter_and_is_listed() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let path = q.store.root().join("leases/bad.json");
    std::fs::write(&path, "{not json").expect("write");
    // Its launch record says its command never started, so once no one holds the lock it is
    // known to be dead.
    let record = serde_json::to_vec(&fast_gate_queue::store::LaunchRecord::admitted());
    std::fs::write(path.with_extension("run"), record.expect("JSON")).expect("write");
    let file = std::fs::File::open(&path).expect("open");
    file.lock().expect("lock");
    let d = q
        .admit(request("a", "q", Class::Suite, 1), Wait::yes(), &mut |_| {
            panic!("unknown cannot be a wait")
        })
        .expect_err("the room it holds is unknown");
    assert_eq!(d.code.id, code::UNREADABLE_ENTRY.id);
    assert!(d.cause.contains("cannot be read"), "{}", d.cause);
    let snap = q.snapshot().expect("the queue still reads");
    assert_eq!(snap.damaged.len(), 1);
    assert_eq!(snap.damaged[0].run, "bad");
    let c = q
        .cancel(&id("bad"))
        .expect("a damaged run can be cancelled");
    assert_eq!(c.reached, fast_gate_queue::Reached::BeforeLaunch);
    file.unlock().expect("release the damaged lease lock");
    let lease = q.admit(request("a", "q", Class::Suite, 1), Wait::No, &mut |_| {});
    assert!(lease.is_ok(), "{lease:?}");
    assert!(!path.exists(), "the dead entry is set aside");
}

#[test]
fn an_unlocked_lease_whose_processes_cannot_be_told_keeps_its_room() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let lease = q
        .admit(request("big", "p", Class::Suite, 6), Wait::No, &mut |_| {})
        .expect("every thread a suite may hold");
    let path = q.store.lease_path(&id("big"));
    let kept = dir.path().join("kept.json");
    std::fs::copy(&path, &kept).expect("a copy");
    let events = dir.path().join("slice");
    std::fs::create_dir(&events).expect("a cgroup folder");
    std::fs::write(events.join("cgroup.events"), "frozen 0\n").expect("no `populated` line");
    let mut record = fast_gate_queue::store::LaunchRecord::admitted();
    record.stage = fast_gate_queue::store::Stage::Running;
    record.slice_dir = Some(events.clone());
    lease.release().expect("release the starter lease lock");
    // The starter is gone and its lock is free; what the slice holds cannot be read.
    std::fs::copy(&kept, &path).expect("the lease again");
    std::fs::write(
        path.with_extension("run"),
        serde_json::to_vec(&record).expect("JSON"),
    )
    .expect("write");
    for (what, broken) in [
        ("an unreadable cgroup.events", None),
        ("a missing launch record", Some(())),
    ] {
        if broken.is_some() {
            std::fs::remove_file(path.with_extension("run")).expect("rm");
        }
        let d = q
            .admit(
                request("next", "p", Class::Suite, 1),
                Wait::yes(),
                &mut |_| panic!("unknown cannot be a wait"),
            )
            .expect_err(what);
        assert_eq!(d.code.id, code::UNREADABLE_ENTRY.id, "{what}: {d:?}");
        assert!(path.exists(), "{what}: the lease is not set aside");
        assert_eq!(
            q.store.tree(&id("big")).expect("an answer"),
            TreeState::Unknown,
            "{what}"
        );
    }
}

#[test]
fn a_run_inside_a_lease_takes_no_second_share() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let mut outer = q
        .admit(
            request("outer", "p", Class::Suite, 6),
            Wait::No,
            &mut |_| {},
        )
        .expect("the outer run");
    let (argv, vars) = helper::helper_command(root, Mode::NoWait, "inner", "p", Class::Suite, 6);
    let inner = match outer.launch(&argv, |cmd| {
        cmd.envs(vars);
    }) {
        Ok(fast_gate_queue::Launch::Started(s)) => s.wait().expect("waits"),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        inner.ended,
        fast_gate_queue::Ended::Exited(exit_status(11)),
        "the launched command is part of the outer run"
    );
    let env = [(fast_gate_queue::LEASE_ENV, "outer")];
    let mut stranger = spawn_env(root, Mode::NoWait, "stranger", "p", Class::Suite, 6, &env);
    assert_eq!(
        stranger.code(),
        Some(3),
        "a variable naming a lease this process is not part of is ignored"
    );
}

fn exit_status(code: i32) -> std::process::ExitStatus {
    std::os::unix::process::ExitStatusExt::from_raw(code << 8)
}

#[test]
fn a_run_lives_while_its_slice_holds_a_process_that_closed_the_lease() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut holder = spawn(dir.path(), Mode::HoldClosed, "h", "p", Class::Suite, 6);
    let pid = await_file(dir.path(), "child-h");
    assert_eq!(holder.code(), Some(0));
    assert_eq!(
        q.store.tree(&id("h")).expect("tree"),
        TreeState::Running,
        "no process holds the lease, but the run's slice still holds one"
    );
    let d = q
        .admit(request("a", "q", Class::Suite, 1), Wait::No, &mut |_| {})
        .expect_err("the run still holds its share");
    assert_eq!(d.code.id, code::WOULD_WAIT.id);
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();
    assert!(killed.expect("kill runs").success());
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while q.store.tree(&id("h")).expect("tree") == TreeState::Running {
        assert!(
            std::time::Instant::now() < end,
            "the run outlived its slice"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_cancel_ends_the_command_through_its_scope_and_spares_the_starter() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut holder = spawn(dir.path(), Mode::Run, "r", "p", Class::Suite, 2);
    await_file(dir.path(), "started-r");
    let end = std::time::Instant::now() + Duration::from_secs(10);
    let running = || {
        q.store
            .launch_record(&id("r"))
            .expect("a readable record")
            .is_some_and(|r| r.stage == fast_gate_queue::store::Stage::Running)
    };
    while !running() {
        assert!(std::time::Instant::now() < end, "the command never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let c = q.cancel(&id("r")).expect("cancel");
    assert!(
        matches!(c.reached, fast_gate_queue::Reached::Scope { .. }),
        "{c:?}"
    );
    let ended = await_file(dir.path(), "ended-r");
    assert!(ended.starts_with("Cancelled(Some("), "{ended}");
    assert_eq!(holder.code(), Some(0), "the starter was not signalled");
}

#[test]
fn a_cancel_before_launch_keeps_the_command_from_starting() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut lease = q
        .admit(request("r", "p", Class::Suite, 1), Wait::No, &mut |_| {})
        .expect("a lease");
    let c = q.cancel(&id("r")).expect("cancel");
    assert_eq!(c.reached, fast_gate_queue::Reached::BeforeLaunch);
    let marker = dir.path().join("ran");
    let argv = ["touch".into(), marker.clone().into_os_string()];
    let launched = lease.launch(&argv, |_| {}).expect("launch");
    assert!(matches!(launched, fast_gate_queue::Launch::Cancelled));
    assert!(!marker.exists(), "the command never ran");
}

#[test]
fn connections_claimed_inside_a_run_are_held_until_the_run_ends() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let mut a = q
        .admit(request("a", "p", Class::Suite, 2), Wait::No, &mut |_| {})
        .expect("run a");
    let (argv, mut vars) = helper::helper_command(root, Mode::Claim, "ca", "p", Class::Suite, 1);
    vars.push(("FGQ_STAY".into(), "1".into()));
    let fast_gate_queue::Launch::Started(holding) = a
        .launch(&argv, |c| {
            c.envs(vars);
        })
        .expect("launch")
    else {
        panic!("cancelled")
    };
    assert_eq!(
        await_file(root, "claim-ca"),
        "11",
        "2 per thread for 2 threads: 4 of 4"
    );
    let mut b = q
        .admit(request("b", "p", Class::Suite, 2), Wait::No, &mut |_| {})
        .expect("run b");
    let (argv, vars) = helper::helper_command(root, Mode::Claim, "cb", "p", Class::Suite, 1);
    let run_claim = |lease: &mut fast_gate_queue::Lease, vars: Vec<(String, String)>| match lease
        .launch(&argv, |c| {
            c.envs(vars);
        }) {
        Ok(fast_gate_queue::Launch::Started(s)) => s.wait().expect("waits").ended,
        other => panic!("{other:?}"),
    };
    let waits = run_claim(&mut b, vars.clone());
    assert_eq!(
        waits,
        fast_gate_queue::Ended::Exited(exit_status(3)),
        "the pool is full"
    );
    q.cancel(&id("a")).expect("cancel a");
    let ended = holding.wait().expect("a ends");
    assert!(matches!(ended.ended, fast_gate_queue::Ended::Cancelled(_)));
    a.release().expect("release run a");
    std::fs::remove_file(root.join("claim-cb")).expect("reset");
    b.release().expect("release run b");
    let mut b = q
        .admit(request("b2", "p", Class::Suite, 2), Wait::No, &mut |_| {})
        .expect("run b again, as a new run");
    let fits = run_claim(&mut b, vars);
    assert_eq!(
        fits,
        fast_gate_queue::Ended::Exited(exit_status(11)),
        "a's claim ended with a"
    );
}
