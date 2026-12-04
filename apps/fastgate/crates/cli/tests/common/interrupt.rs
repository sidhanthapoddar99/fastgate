//! Fixtures that interrupt only a child this integration test spawned.

use super::Sample;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub fn interrupt_when_ready(command: &mut Command, ready: &Path) -> Output {
    interrupt_at_barrier(command, ready, || {})
}

/// Interrupts once `ready` holds, such as when the run's log shows a state.
pub fn interrupt_when(command: &mut Command, ready: impl FnMut() -> bool) -> Output {
    interrupt_with(command, ready, || {}, || {})
}

pub fn interrupt_at_barrier(command: &mut Command, ready: &Path, release: impl FnOnce()) -> Output {
    interrupt_with_hooks(command, ready, || {}, release)
}

pub fn interrupt_after_inspecting_barrier(
    command: &mut Command,
    ready: &Path,
    inspect: impl FnOnce(),
) -> Output {
    interrupt_with_hooks(command, ready, inspect, || {})
}

fn interrupt_with_hooks(
    command: &mut Command,
    ready: &Path,
    inspect: impl FnOnce(),
    release: impl FnOnce(),
) -> Output {
    interrupt_with(command, || ready.exists(), inspect, release)
}

fn interrupt_with(
    command: &mut Command,
    mut ready: impl FnMut() -> bool,
    inspect: impl FnOnce(),
    release: impl FnOnce(),
) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .expect("start fastgate");
    let pin = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).expect("pin fixture");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        if let Some(status) = child.try_wait().expect("status") {
            let out = child.wait_with_output().expect("the early exit report");
            let report = String::from_utf8_lossy(&out.stdout);
            panic!("fastgate exited with {status} before the producer started\n{report}");
        }
        if Instant::now() >= deadline {
            let _ = pidfd_send_signal(&pin, Signal::KILL);
            let _ = child.wait();
            panic!("producer did not start");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    inspect();
    pidfd_send_signal(&pin, Signal::INT).expect("interrupt fixture");
    release();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().expect("status").is_none() {
        if Instant::now() >= deadline {
            let _ = pidfd_send_signal(&pin, Signal::KILL);
            let _ = child.wait();
            panic!("fastgate did not finish after interrupt");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().expect("interrupted result")
}

pub fn active_store(path: &Path) -> fastgate_queue::Store {
    let legacy = fastgate_queue::Store::at(path).expect("fixture queue");
    if path.join("jobs.activation").is_file() {
        return legacy
            .activate_jobs()
            .expect("activate job layout")
            .store()
            .expect("job store");
    }
    legacy
}

/// Every Stop fails, so the slice stays linked until the test's own cleanup stops it.
pub struct RefusedStop {
    pub sample: Sample,
    path: String,
    real_path: String,
}

impl RefusedStop {
    /// Stop exits 42 with no report. fastgate cannot tell that from an accepted Stop whose reply
    /// was lost, so a caller that waits for the slice to unlink stops only when it is interrupted
    /// or cancelled.
    pub fn new(sample: Sample) -> Self {
        Self::with_stop(sample, "exit 42")
    }

    /// Stop fails as systemd refuses it, before it adds a job, so a caller waits only for the
    /// short grace.
    pub fn by_manager(sample: Sample) -> Self {
        Self::with_stop(
            sample,
            "echo 'Call failed: Operation refused, unit fixture.slice may be requested by \
             dependency only (it is configured to refuse manual start/stop).' >&2; exit 1",
        )
    }

    fn with_stop(sample: Sample, stop: &str) -> Self {
        let shim = sample.dir.path().join("busctl");
        std::fs::write(
            &shim,
            format!(
                r#"#!/bin/sh
case " $* " in
  *' org.freedesktop.systemd1.Unit Stop '*) {stop} ;;
esac
PATH="$FG_REAL_PATH" exec busctl "$@"
"#
            ),
        )
        .expect("write Stop refusal shim");
        std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700))
            .expect("executable shim");
        let real_path = std::env::var("PATH").expect("PATH");
        let path = format!("{}:{real_path}", sample.dir.path().display());
        Self {
            sample,
            path,
            real_path,
        }
    }

    pub fn env(&self) -> [(&str, &str); 2] {
        [("PATH", &self.path), ("FG_REAL_PATH", &self.real_path)]
    }

    pub fn store(&self) -> fastgate_queue::Store {
        active_store(&self.sample.runtime().join("fastgate/queue"))
    }

    pub fn assert_retirement_pending(&self, run: &fastgate_queue::RunId) -> u32 {
        use fastgate_queue::TreeState;

        let store = self.store();
        let record = store
            .launch_record(run)
            .expect("launch lookup")
            .expect("active launch");
        let dir = record.slice_dir.as_ref().expect("verified slice");
        await_empty_linked_slice(dir);
        assert_eq!(store.tree(run).expect("tree verdict"), TreeState::Unknown);
        store
            .scan()
            .expect("queue scan")
            .leases
            .iter()
            .find(|entry| entry.lease.run() == run)
            .expect("the original lease still charges admission")
            .lease
            .grant
            .threads
    }
}

fn await_empty_linked_slice(dir: &Path) {
    use fastgate_process::{cgroup::retirement_file, deadline::MonotonicDeadline};
    use rustix::fs::{Mode, OFlags};

    let pin = rustix::fs::open(
        dir,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("refused slice remains linked");
    // The startup acknowledgement can arrive while the supervisor is still exiting.
    let deadline = Instant::now() + Duration::from_secs(60);
    let cutoff = MonotonicDeadline::from_instant(deadline).expect("counter cutoff");
    loop {
        let events = retirement_file(&pin, "cgroup.events", cutoff)
            .expect("read refused slice population")
            .expect("refused slice remains linked");
        if events.lines().any(|line| line == "populated 0") {
            assert!(rustix::fs::fstat(&pin).expect("cgroup stat").st_nlink > 0);
            return;
        }
        assert!(
            Instant::now() < deadline,
            "refused slice did not drain: {events}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

impl Drop for RefusedStop {
    fn drop(&mut self) {
        let store = self.store();
        if let Ok(scan) = store.scan() {
            for live in scan.leases {
                if let Ok(Some(record)) = store.launch_record(live.lease.run()) {
                    record.stop_verified_slice();
                }
            }
        }
    }
}
