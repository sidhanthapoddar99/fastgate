//! The startup shell joins every child it forks before it execs the workload.
//!
//! A detached strace starts by forking an attach helper and waiting for any child, and takes the
//! first child exit for the helper's. A child the shell forked and never waited for can outlive
//! the exec, and its exit then lets strace exec the target before the target is traced. The test
//! traces the shell and holds each child's exit, which a traced child reports to its tracer first.
//! A held child goes back to the shell only while the shell sleeps in wait4, which is a join. One
//! still held when the shell execs was not joined, so it would reach the workload as its child.

use super::{Descriptors, Environment, wait_script};
use crate::process::{reaper, scope::wait_until};
use nix::sys::ptrace::{self, Event, Options};
use nix::sys::signal::{Signal, kill};
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid, waitpid};
use nix::unistd::Pid;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

#[test]
fn an_isolated_start_joins_every_child_before_the_workload_starts() {
    let script = wait_script(
        &["KEEP"],
        Environment {
            isolated: true,
            descriptors: Descriptors::NullInput,
            ..Environment::default()
        },
    )
    .expect("isolated startup script");
    let (children, out) = trace_start(&script, "/usr/bin/env");
    assert!(out.status.success(), "{out:?}");
    let env = String::from_utf8_lossy(&out.stdout);
    assert!(env.lines().any(|line| line == "KEEP=carried"), "{env}");
    assert!(
        !env.contains("DROP="),
        "an inherited export reached the workload: {env}"
    );
    assert!(!children.is_empty(), "the trace saw the shell fork nothing");
    let late: Vec<_> = children
        .iter()
        .filter(|child| child.fate != Fate::Joined)
        .collect();
    assert!(
        late.is_empty(),
        "still the shell's children at its exec: {late:?}"
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Running, or stopped by the tracer.
    Running,
    /// Exited, with its exit kept from the shell.
    Held,
    /// Handed back while the shell slept in wait4.
    Joined,
    /// Handed back after the shell's exec, so the workload inherited it.
    Late,
}

#[derive(Debug)]
struct Forked {
    pid: Pid,
    fate: Fate,
}

/// The tracer's view of one startup shell, from its acknowledgement to its exec.
struct Tracer {
    shell: Pid,
    children: Vec<Forked>,
    execd: bool,
}

/// Starts `script` with `workload`, traces the shell until it has exec'd and every child it forked
/// has been handed back, and returns those children with the workload's output.
fn trace_start(script: &str, workload: &str) -> (Vec<Forked>, Output) {
    let folder = tempfile::tempdir().expect("temp");
    let mut shell = start_shell(script, &folder.path().join("start"), workload);
    let pid = Pid::from_raw(i32::try_from(shell.id()).expect("pid"));
    let deadline = Instant::now() + Duration::from_secs(10);
    seize_at_acknowledgement(pid, deadline);
    let mut ack = shell.stdin.take().expect("acknowledgement pipe");
    ack.write_all(b"start\n").expect("acknowledge the shell");
    drop(ack);
    let mut tracer = Tracer {
        shell: pid,
        children: Vec::new(),
        execd: false,
    };
    let done = wait_until(deadline, Duration::from_micros(100), || tracer.step());
    if !done {
        tracer.kill_all();
    }
    let out = shell.wait_with_output().expect("reap the workload");
    assert!(done, "the shell did not reach its exec: {out:?}");
    (tracer.children, out)
}

/// The startup shell with one inherited export and one carried value. The reaper's spawn keeps
/// the shell's stops and exit for this test, so another test's sweep cannot consume them.
fn start_shell(script: &str, marker: &Path, workload: &str) -> std::process::Child {
    let mut command = Command::new("/bin/bash");
    command
        .args(["-p", "-c", script, "fastgate-start"])
        .arg(marker)
        .arg(workload)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("DROP", "inherited")
        .env("FASTGATE_GUARD_V_0", "carried")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    reaper::spawn(&mut command).expect("start the shell")
}

/// Traces the shell's forks and exec from the moment it reads its acknowledgement, which comes
/// after its own exec.
fn seize_at_acknowledgement(pid: Pid, deadline: Instant) {
    let reading = wait_until(deadline, Duration::from_millis(1), || {
        asleep_in(pid, libc::SYS_read)
    });
    assert!(reading, "the shell never waited for its acknowledgement");
    let options = Options::PTRACE_O_TRACEFORK
        | Options::PTRACE_O_TRACEVFORK
        | Options::PTRACE_O_TRACECLONE
        | Options::PTRACE_O_TRACEEXEC;
    ptrace::seize(pid, options).expect("trace the shell");
}

impl Tracer {
    /// Handles what changed since the last step; whether the trace is complete.
    fn step(&mut self) -> bool {
        if !self.execd {
            self.shell_event();
        }
        for index in 0..self.children.len() {
            self.child_event(index);
        }
        self.execd
            && self
                .children
                .iter()
                .all(|child| matches!(child.fate, Fate::Joined | Fate::Late))
    }

    fn shell_event(&mut self) {
        let shell = self.shell;
        let flags = WaitPidFlag::WNOHANG | WaitPidFlag::__WALL;
        let resumed = match waitpid(shell, Some(flags)).expect("read the shell's state") {
            WaitStatus::StillAlive => Ok(()),
            WaitStatus::PtraceEvent(_, Signal::SIGTRAP, event) if forked(event) => {
                let child = ptrace::getevent(shell).expect("the new child's PID");
                self.children.push(Forked {
                    pid: Pid::from_raw(i32::try_from(child).expect("pid")),
                    fate: Fate::Running,
                });
                ptrace::cont(shell, None)
            }
            WaitStatus::PtraceEvent(_, Signal::SIGTRAP, event)
                if event == Event::PTRACE_EVENT_EXEC as i32 =>
            {
                self.execd = true;
                ptrace::detach(shell, None)
            }
            WaitStatus::PtraceEvent(..) => ptrace::cont(shell, None),
            WaitStatus::Stopped(_, signal) => ptrace::cont(shell, signal),
            ended => panic!("the shell ended before its exec: {ended:?}"),
        };
        resumed.expect("resume the shell");
    }

    /// The one move of a child's fate: a running child that exits is held, and a held child is
    /// handed back while the shell sleeps in wait4, or after the shell's exec.
    fn child_event(&mut self, index: usize) {
        let child = &mut self.children[index];
        if child.fate == Fate::Running {
            let peek = WaitPidFlag::WEXITED
                | WaitPidFlag::WSTOPPED
                | WaitPidFlag::WNOHANG
                | WaitPidFlag::WNOWAIT
                | WaitPidFlag::__WALL;
            match waitid(Id::Pid(child.pid), peek).expect("read a child's state") {
                WaitStatus::StillAlive => return,
                WaitStatus::Exited(..) | WaitStatus::Signaled(..) => child.fate = Fate::Held,
                _ => return resume(child.pid),
            }
        }
        if child.fate != Fate::Held {
            return;
        }
        let fate = if self.execd {
            Fate::Late
        } else if asleep_in(self.shell, libc::SYS_wait4) {
            Fate::Joined
        } else {
            return;
        };
        waitpid(child.pid, Some(WaitPidFlag::__WALL)).expect("hand the exit back");
        child.fate = fate;
    }

    /// Ends the shell and every child still traced, whose open pipes would otherwise keep the
    /// workload's output from ending. A child already handed back may have a reused PID.
    fn kill_all(&self) {
        let traced = self
            .children
            .iter()
            .filter(|child| matches!(child.fate, Fate::Running | Fate::Held));
        for pid in std::iter::once(self.shell).chain(traced.map(|child| child.pid)) {
            let _ = kill(pid, Signal::SIGKILL);
        }
    }
}

fn forked(event: i32) -> bool {
    [
        Event::PTRACE_EVENT_FORK,
        Event::PTRACE_EVENT_VFORK,
        Event::PTRACE_EVENT_CLONE,
    ]
    .iter()
    .any(|kind| *kind as i32 == event)
}

/// Resumes a child from a ptrace stop, with the signal it stopped for. Only the shell's own
/// children can reach the workload, so a child's children are left untraced.
fn resume(pid: Pid) {
    let resumed = match waitpid(pid, Some(WaitPidFlag::__WALL)).expect("read a child's stop") {
        WaitStatus::Stopped(_, signal) => ptrace::cont(pid, signal),
        WaitStatus::PtraceEvent(_, _, event) if event == Event::PTRACE_EVENT_STOP as i32 => {
            ptrace::setoptions(pid, Options::empty()).and_then(|()| ptrace::cont(pid, None))
        }
        _ => ptrace::cont(pid, None),
    };
    resumed.expect("resume a child");
}

/// Whether `pid` sleeps in system call `number`. A process in a ptrace stop still reports the
/// last call it made, so only an interruptible sleep counts.
fn asleep_in(pid: Pid, number: libc::c_long) -> bool {
    let sleeping = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('S'))
    });
    sleeping
        && std::fs::read_to_string(format!("/proc/{pid}/syscall")).is_ok_and(|text| {
            text.split_whitespace()
                .next()
                .and_then(|first| first.parse::<libc::c_long>().ok())
                == Some(number)
        })
}
