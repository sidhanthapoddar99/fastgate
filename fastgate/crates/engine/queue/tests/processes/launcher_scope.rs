//! systemd-oomd ends a launcher's scope: it kills by signal and marks the scope, the kernel counts
//! no OOM kill for that, and under `OOMPolicy=continue` systemd records no failed result. The
//! watches read the mark and end the whole scope, and the waiter settles the lost launcher as a
//! memory retirement from the mark it reads through the scope's pin. The kernel's own kills in the
//! scope take the payload before the launcher, so the launcher's watch outlives them.

use super::floor::{OOM_CAP, start_oom_fixture, wait_for_start_receipt};
use super::{held, helper, serial};
use fastgate_queue::Ended;
use fastgate_queue::launch::GRACE;
use fastgate_schedule::{Class, Wait};
use rustix::fs::{XattrFlags, setxattr};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long the stand-in for systemd-oomd waits after the test starts waiting on the run: the
/// fixture's waiter runs only inside that wait, where a real one runs from the launch on.
const WAITER_STARTS: Duration = Duration::from_millis(200);

fn mark(scope: &Path) {
    for (name, value) in [("user.oomd_ooms", b"1"), ("user.oomd_kill", b"2")] {
        setxattr(scope, name, value, XattrFlags::empty()).expect("mark the launcher scope");
    }
}

/// A held command whose launcher runs in a scope of its own, in the run's slice.
struct HeldInScope {
    // Dropped first, so a failed test ends the slice before it waits for the run.
    _cleanup: held::SliceCleanup,
    run: helper::HeldLaunch,
    slice: PathBuf,
    scope: PathBuf,
    _lease: fastgate_queue::Lease,
    _root: tempfile::TempDir,
}

/// Starts run `name` and leaves its gate closed; `None` where scopes are missing.
fn held_in_scope(name: &str) -> Option<HeldInScope> {
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fastgate_queue::scope::available() {
        return None;
    }
    let mut request = helper::request(name, "p", Class::Suite, 1);
    request.ask.memory = OOM_CAP;
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let (gate, input) = held::Gate::new();
    let command = [
        "/bin/bash".into(),
        "-c".into(),
        format!("{}\nexec sleep 30", held::hold_script()).into(),
    ];
    let started = helper::started(lease.launch(&command, |cmd| {
        cmd.stdin(input);
    }));
    let run = helper::HeldLaunch::new(started, gate);
    wait_for_start_receipt(run.started());
    let record = q
        .store
        .launch_record(lease.run())
        .expect("read launch")
        .expect("launch record");
    let slice = record.slice_dir.expect("owned slice");
    let record_path = q.store.lease_path(lease.run()).with_extension("run");
    let mut cleanup = held::SliceCleanup::new(record_path);
    cleanup.remember();
    Some(HeldInScope {
        run,
        scope: slice.join(record.scope.expect("launcher scope")),
        slice,
        _cleanup: cleanup,
        _lease: lease,
        _root: root,
    })
}

/// Only the mark is written here: the watches must end the scope on it.
#[test]
fn an_oomd_mark_ends_the_launcher_scope_as_a_memory_retirement() {
    let _one = serial();
    let Some(fixture) = held_in_scope("oomd-launcher") else {
        return;
    };
    fixture.run.gate.release();
    let scope = fixture.scope;
    let (done, ended) = mpsc::channel::<()>();
    let oomd = std::thread::spawn(move || {
        std::thread::sleep(WAITER_STARTS);
        mark(&scope);
        if ended.recv_timeout(Duration::from_secs(10)).is_err() {
            // Nothing ended the scope: end it so the test fails on time instead of hanging.
            let _ = std::fs::write(scope.join("cgroup.kill"), "1");
            return false;
        }
        true
    });
    let finished = fixture.run.wait();
    let _ = done.send(());
    let watched = oomd.join().expect("the oomd stand-in");
    let finished = finished.expect("a lost launcher with an oomd mark is judged");
    assert!(watched, "no watch ended the marked launcher scope");
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("OOM kill in the launcher scope"), "{why}");
    assert!(!fixture.slice.exists(), "the original cgroup must be gone");
}

/// The launcher's own watch runs inside its scope, so it ends with the launcher when the kernel
/// kills the launcher first; it is stopped here to stand in for that. The waiter runs outside the
/// scope, ends it on the mark, and stops the rest of the slice at once, here a sibling scope that
/// would otherwise keep the slice populated through the waiter's grace.
#[test]
fn a_waiter_ends_a_marked_launcher_scope_and_its_slice_without_the_grace() {
    let _one = serial();
    // A waiter that paid the grace would pay it each time, and a busy machine does not.
    let mut took = Vec::new();
    while took.iter().all(|took| *took >= GRACE) {
        assert!(took.len() < 3, "each run settled after the grace: {took:?}");
        let Some(fixture) = held_in_scope("oomd-stopped-launcher") else {
            return;
        };
        took.push(settles_after_the_mark(fixture));
    }
}

/// How long after the mark the run of `fixture` settled.
fn settles_after_the_mark(mut fixture: HeldInScope) -> Duration {
    use rustix::process::{Signal, pidfd_send_signal};

    let proof = fixture.run.gate.ready().duplicate();
    let mut sibling = sibling_scope(&fixture.slice);
    fixture.run.gate.release();
    let scope = fixture.scope;
    let (done, ended) = mpsc::channel::<()>();
    let oomd = std::thread::spawn(move || {
        std::thread::sleep(WAITER_STARTS);
        pidfd_send_signal(&proof.launcher, Signal::STOP).expect("stop the launcher");
        mark(&scope);
        let marked = Instant::now();
        if ended.recv_timeout(Duration::from_secs(10)).is_err() {
            // Nothing ended the scope: end it so the test fails on time instead of hanging.
            let _ = std::fs::write(scope.join("cgroup.kill"), "1");
        }
        marked
    });
    let finished = fixture.run.wait();
    let settled = Instant::now();
    let _ = done.send(());
    let marked = oomd.join().expect("the oomd stand-in");
    let finished = finished.expect("a lost launcher with an oomd mark is judged");
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("OOM kill in the launcher scope"), "{why}");
    assert!(
        sibling.try_wait().expect("the sibling").is_some(),
        "the slice was stopped with the sibling in it"
    );
    assert!(!fixture.slice.exists(), "the original cgroup must be gone");
    settled.saturating_duration_since(marked)
}

/// A sleeper in its own scope in the run's slice, beside the launcher's scope.
fn sibling_scope(slice: &Path) -> std::process::Child {
    let unit = slice
        .file_name()
        .and_then(|name| name.to_str())
        .expect("slice unit");
    let mut child = std::process::Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect"])
        .arg(format!("--slice={unit}"))
        .args(["-p", "OOMPolicy=continue", "--", "sleep", "300"])
        .spawn()
        .expect("start the sibling scope");
    let cutoff = Instant::now() + Duration::from_secs(10);
    let placed = format!("/{unit}/");
    let reached = loop {
        let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", child.id()));
        if cgroup.is_ok_and(|cgroup| cgroup.contains(&placed)) {
            break true;
        }
        if Instant::now() >= cutoff {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if reached {
        child
    } else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the sibling never reached the run's slice");
    }
}

/// The kernel picks its OOM victim in the launcher's scope by size and score, and the launcher can
/// be the largest process there: right after a kill, the victim's memory is still charged while it
/// exits, so a read by the launcher has the kernel choose again among what is left. The payload,
/// and so every process it starts, ranks above the launcher, so the kernel kills them first and the
/// launcher's watch lives to end the scope. The launcher keeps the score it was started with.
#[test]
fn a_payload_ranks_above_its_launcher_for_the_kernels_oom_kills() {
    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    let (_lease, started, gate) = start_oom_fixture(&q);
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready().duplicate();
    let score = |pid: u32| -> i32 {
        let path = format!("/proc/{pid}/oom_score_adj");
        let text = std::fs::read_to_string(&path).expect("the kernel's OOM score");
        text.trim().parse().expect("a whole number")
    };
    assert_eq!(score(proof.payload_pid), 1000, "the payload's OOM score");
    let started_with = score(std::process::id());
    assert_eq!(
        score(proof.launcher_pid),
        started_with,
        "the launcher's OOM score"
    );
    run.gate.release();
    let finished = run.wait().expect("the held payload ends");
    assert!(
        matches!(finished.ended, Ended::Exited(status) if status.success()),
        "{finished:?}"
    );
}
