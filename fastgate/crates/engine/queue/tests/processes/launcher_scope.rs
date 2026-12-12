//! systemd-oomd ends a launcher's scope: it kills by signal and marks the scope, the kernel counts
//! no OOM kill for that, and under `OOMPolicy=continue` systemd records no failed result. The
//! watches read the mark and end the whole scope, and the waiter settles the lost launcher as a
//! memory retirement from the mark it reads through the scope's pin.

use super::floor::{OOM_CAP, wait_for_start_receipt};
use super::{held, helper, serial};
use fastgate_base::RunId;
use fastgate_queue::{Ended, Launch};
use fastgate_schedule::{Class, Wait};
use rustix::fs::{XattrFlags, setxattr};
use std::path::Path;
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

/// Only the mark is written here: the watches must end the scope on it.
#[test]
fn an_oomd_mark_ends_the_launcher_scope_as_a_memory_retirement() {
    const RUN: &str = "oomd-launcher";
    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fastgate_queue::scope::available() {
        return;
    }
    let mut request = helper::request(RUN, "p", Class::Suite, 1);
    request.ask.memory = OOM_CAP;
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let (gate, input) = held::Gate::new();
    let command = [
        "/bin/bash".into(),
        "-c".into(),
        format!("{}\nexec sleep 30", held::hold_script()).into(),
    ];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.stdin(input);
        })
        .expect("launch")
    else {
        panic!("the command did not start");
    };
    let run = helper::HeldLaunch::new(started, gate);
    wait_for_start_receipt(run.started());
    let id = RunId::new(RUN).expect("id");
    let record = q
        .store
        .launch_record(&id)
        .expect("read launch")
        .expect("launch record");
    let dir = record.slice_dir.expect("owned slice");
    let scope = dir.join(record.scope.expect("launcher scope"));
    let mut cleanup = held::SliceCleanup::new(q.store.lease_path(&id).with_extension("run"));
    cleanup.remember();
    run.gate.release();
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
    let finished = run.wait();
    let _ = done.send(());
    let watched = oomd.join().expect("the oomd stand-in");
    let finished = finished.expect("a lost launcher with an oomd mark is judged");
    assert!(watched, "no watch ended the marked launcher scope");
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("OOM kill in the launcher scope"), "{why}");
    assert!(!dir.exists(), "the original cgroup must be gone");
}

/// The launcher's own watch runs inside its scope, so it ends with the launcher when the kernel
/// kills the launcher first; it is stopped here to stand in for that. The waiter runs outside the
/// scope, ends it on the mark, and stops the rest of the slice at once, here a sibling scope that
/// would otherwise keep the slice populated through the waiter's grace.
#[test]
fn a_waiter_ends_a_marked_launcher_scope_and_its_slice_without_the_grace() {
    use rustix::process::{Signal, pidfd_send_signal};

    const RUN: &str = "oomd-stopped-launcher";
    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fastgate_queue::scope::available() {
        return;
    }
    let mut request = helper::request(RUN, "p", Class::Suite, 1);
    request.ask.memory = OOM_CAP;
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let (gate, input) = held::Gate::new();
    let command = [
        "/bin/bash".into(),
        "-c".into(),
        format!("{}\nexec sleep 30", held::hold_script()).into(),
    ];
    let Launch::Started(started) = lease
        .launch(&command, |cmd| {
            cmd.stdin(input);
        })
        .expect("launch")
    else {
        panic!("the command did not start");
    };
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready().duplicate();
    wait_for_start_receipt(run.started());
    let id = RunId::new(RUN).expect("id");
    let record = q
        .store
        .launch_record(&id)
        .expect("read launch")
        .expect("launch record");
    let dir = record.slice_dir.expect("owned slice");
    let scope = dir.join(record.scope.expect("launcher scope"));
    let mut cleanup = held::SliceCleanup::new(q.store.lease_path(&id).with_extension("run"));
    cleanup.remember();
    let mut sibling = sibling_scope(&dir);
    run.gate.release();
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
    let finished = run.wait();
    let settled = Instant::now();
    let _ = done.send(());
    let marked = oomd.join().expect("the oomd stand-in");
    let finished = finished.expect("a lost launcher with an oomd mark is judged");
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("OOM kill in the launcher scope"), "{why}");
    let took = settled.saturating_duration_since(marked);
    assert!(
        took < Duration::from_millis(2500),
        "the run settled {took:?} after the mark"
    );
    assert!(
        sibling.try_wait().expect("the sibling").is_some(),
        "the slice was stopped with the sibling in it"
    );
    assert!(!dir.exists(), "the original cgroup must be gone");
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
