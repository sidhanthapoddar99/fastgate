//! Observe a live command's exit independently of the queue's resource checks.

use crate::bounded_io::MonotonicDeadline;
use crate::machine::{group, members, procs};
use rustix::fd::OwnedFd;
use rustix::process::{Signal, pidfd_send_signal};
use std::path::{Path, PathBuf};
use std::thread::{Builder, JoinHandle};
use std::time::Duration;

type Observation = Result<MonotonicDeadline, String>;

pub(in crate::launch) struct LiveWatch(JoinHandle<Observation>);

impl LiveWatch {
    pub(in crate::launch) fn start(
        pid: u32,
        dir: PathBuf,
        cutoff: MonotonicDeadline,
    ) -> Result<Self, String> {
        let pidfd = procs::pin(pid)?;
        Builder::new()
            .name("fastgate-live-deadline".into())
            .spawn(move || watch(&pidfd, &dir, cutoff))
            .map(Self)
            .map_err(|error| format!("the live deadline watcher could not start: {error}"))
    }

    pub(super) fn observed_exit(self) -> Observation {
        self.0
            .join()
            .map_err(|_| "the live deadline watcher stopped unexpectedly".to_owned())?
    }
}

fn watch(pidfd: &OwnedFd, dir: &Path, cutoff: MonotonicDeadline) -> Observation {
    if let Some(exit) = observe_until(pidfd, cutoff)? {
        if exit >= cutoff {
            signal_slice(dir, Signal::KILL)?;
        }
        return Ok(exit);
    }
    // Stop the exact payload before any traversal or queue I/O, then stop its descendants.
    let signal = pidfd_send_signal(pidfd, Signal::KILL);
    let settled = observe_until(
        pidfd,
        MonotonicDeadline::after(fastgate_process::process::capture::GRACE)
            .expect("retirement clock"),
    );
    signal_slice(dir, Signal::KILL)?;
    if let Err(error) = signal
        && error != rustix::io::Errno::SRCH
    {
        return Err(format!("the live payload could not be killed: {error}"));
    }
    settled?.ok_or_else(|| "the live payload exit could not be confirmed after SIGKILL".into())
}

fn observe_until(
    pidfd: &OwnedFd,
    cutoff: MonotonicDeadline,
) -> Result<Option<MonotonicDeadline>, String> {
    loop {
        if procs::exited_within(pidfd, cutoff.remaining())? {
            return Ok(MonotonicDeadline::after(Duration::ZERO));
        }
        if cutoff.expired() {
            return Ok(None);
        }
    }
}

pub(super) fn signal_slice(dir: &Path, signal: Signal) -> Result<(), String> {
    members::members(dir).and_then(|candidates| group::signal_descendants(candidates, signal))
}
