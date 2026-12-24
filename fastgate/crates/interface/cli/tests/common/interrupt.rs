//! Fixtures that interrupt only a child this integration test spawned.

use super::Sample;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// How long a case may take, the `budget` of the target `cli-tests`. What comes before the interrupt
/// is the fixture's own way there, a server's start or a build, and says nothing about fastgate. So a
/// loaded machine may take all of it, and only a producer that never starts is a fault.
const CASE_BUDGET: Duration = Duration::from_mins(3);

/// A script for `sh` that kills the fastgate process that `nth`, a word of the shell, counts from it
/// upwards, 1 being the nearest. The caller must have that many of its own above the script.
#[cfg(target_os = "linux")]
pub(crate) fn kills_fastgate(nth: &str) -> String {
    let program = r#"
import os, signal, sys
pid, found = os.getpid(), []
while pid > 1:
    pid = int(open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[1])
    try:
        name = os.path.basename(os.readlink(f"/proc/{pid}/exe"))
    except OSError:
        continue
    if name.startswith("fastgate"):
        found.append(pid)
os.kill(found[int(sys.argv[1]) - 1], signal.SIGKILL)
"#;
    format!("python3 - \"{nth}\" <<'PY'{program}PY\nsleep 60\n")
}

pub(crate) fn interrupt_when_ready(command: &mut Command, ready: &Path) -> Output {
    interrupt_at_barrier(command, ready, || {})
}

/// As [`interrupt_when_ready`], and goes on pressing Ctrl-C until fastgate has ended.
pub(crate) fn interrupt_until_the_end(command: &mut Command, ready: &Path) -> Output {
    let press = |pin: OwnedFd| {
        std::thread::spawn(move || {
            while pidfd_send_signal(&pin, Signal::INT).is_ok() {
                std::thread::sleep(Duration::from_millis(600));
            }
        });
    };
    interrupt_with(command, || ready.exists(), || {}, press)
}

/// Interrupts once `ready` holds, such as when the run's log shows a state.
pub(crate) fn interrupt_when(command: &mut Command, ready: impl FnMut() -> bool) -> Output {
    interrupt_with(command, ready, || {}, drop)
}

pub(crate) fn interrupt_at_barrier(
    command: &mut Command,
    ready: &Path,
    release: impl FnOnce(),
) -> Output {
    interrupt_with_hooks(command, ready, || {}, release)
}

pub(crate) fn interrupt_after_inspecting_barrier(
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
    interrupt_with(command, || ready.exists(), inspect, |_| release())
}

fn interrupt_with(
    command: &mut Command,
    mut ready: impl FnMut() -> bool,
    inspect: impl FnOnce(),
    release: impl FnOnce(OwnedFd),
) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .expect("start fastgate");
    let pin = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).expect("pin fixture");
    let deadline = Instant::now() + CASE_BUDGET;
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
    release(pin);
    output_within(
        child,
        Duration::from_secs(15),
        "fastgate did not finish after interrupt",
    )
}

/// Drain both pipes while waiting for the exit. Even a small JSON report can
/// exceed the pipe capacity under load. Pin the child before another thread
/// can reap it, so a last-resort timeout can never signal a reused PID.
#[track_caller]
pub(crate) fn output_within(child: Child, limit: Duration, timeout: &str) -> Output {
    let pin = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).expect("pin fixture");
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = send.send(child.wait_with_output());
    });
    match receive.recv_timeout(limit) {
        Ok(result) => result.expect("fixture output"),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let _ = pidfd_send_signal(&pin, Signal::KILL);
            panic!("{timeout}");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("fixture reader stopped"),
    }
}

pub(crate) fn active_store(path: &Path) -> fastgate_queue::Store {
    fastgate_queue::Store::at(path).expect("fixture queue")
}

/// Every Stop fails, so the slice stays linked until the test's own cleanup stops it.
pub(crate) struct RefusedStop {
    pub sample: Sample,
    bus: FakeSystemd,
    path: String,
    real_path: String,
}

impl RefusedStop {
    /// Stop gets no reply: the bus closes the call. fastgate cannot tell that from an accepted Stop
    /// whose reply was lost, so a caller that waits for the slice to unlink stops only when it is
    /// interrupted or cancelled.
    pub(crate) fn new(sample: Sample) -> Self {
        Self::with_rules(sample, Answer::Drop, Vec::new())
    }

    /// Stop fails as systemd refuses it, before it adds a job, so a caller waits only for the
    /// short grace.
    pub(crate) fn by_manager(sample: Sample) -> Self {
        let refusal = Answer::error(
            "org.freedesktop.systemd1.OnlyByDependency",
            "Operation refused, unit fixture.slice may be requested by dependency only (it is \
             configured to refuse manual start/stop).",
        );
        Self::with_rules(sample, refusal, Vec::new())
    }

    /// Every Stop gets the answer `stop`, and `rules` change other calls.
    pub(crate) fn with_rules(sample: Sample, stop: Answer, mut rules: Vec<Rule>) -> Self {
        rules.push(
            Rule::on("Stop")
                .and(|call| call.interface == "org.freedesktop.systemd1.Unit")
                .answer(stop),
        );
        let bus = FakeSystemd::start_in(&sample.runtime(), rules).expect("fake systemd bus");
        let real_path = std::env::var("PATH").expect("PATH");
        let path = format!("{}:{real_path}", sample.dir.path().display());
        Self {
            sample,
            bus,
            path,
            real_path,
        }
    }

    /// The fake bus, and the sample's folder first on `PATH` for a test's own shims.
    pub(crate) fn env(&self) -> [(&str, &str); 5] {
        let [bus, runtime, manager] = self.bus.env();
        [
            bus,
            runtime,
            manager,
            ("PATH", &self.path),
            ("FG_REAL_PATH", &self.real_path),
        ]
    }

    pub(crate) fn store(&self) -> fastgate_queue::Store {
        active_store(&self.sample.runtime().join("fastgate/queue"))
    }

    pub(crate) fn assert_retirement_pending(&self, run: &fastgate_base::RunId) -> u32 {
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
    use fastgate_base::deadline::MonotonicDeadline;
    use fastgate_exec::isolation::systemd::cgroup::retirement_file;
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
            let gone =
                fastgate_exec::isolation::systemd::cgroup::unlinked(&pin).expect("unlink probe");
            assert!(!gone, "the refused slice stays linked");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "refused slice did not drain: {events}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The reads of a scope's properties.
pub(crate) fn scope_reads() -> Rule {
    Rule::reads().and(|call| call.path.ends_with("_2escope"))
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

/// Kills every fastgate process of the home of `sample` at one moment, so none of them can say
/// anything.
#[cfg(target_os = "linux")]
#[track_caller]
pub(crate) fn kill_every_fastgate(sample: &super::Sample) {
    const KILL: &str = r#"
import os, signal, sys
home, found = f"FASTGATE_HOME={sys.argv[1]}".encode(), []
for pid in filter(str.isdigit, os.listdir("/proc")):
    try:
        name = os.path.basename(os.readlink(f"/proc/{pid}/exe"))
        ours = home in open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
    except OSError:
        continue
    if name.startswith("fastgate") and ours:
        found.append(int(pid))
for how in (signal.SIGSTOP, signal.SIGKILL):
    for pid in found:
        os.kill(pid, how)
sys.exit(not found)
"#;
    let home = sample.home.path().join("fastgate");
    let mut kill = Command::new("python3");
    let killed = kill.args(["-c", KILL]).arg(home).status();
    assert!(killed.expect("python runs").success());
}
