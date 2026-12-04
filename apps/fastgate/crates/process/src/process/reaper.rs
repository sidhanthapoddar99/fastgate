//! Wait ownership during a producer's lifetime. A direct child keeps its status for its
//! caller. Only a child adopted from a descendant is eligible for the background wait.

use rustix::fd::{AsFd, OwnedFd};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, WaitId, WaitIdOptions, pidfd_open, waitid};
use signal_hook::{SigId, consts::SIGCHLD, low_level};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const CATCH_UP: Duration = Duration::from_millis(100);
const SWEEP_BUDGET: Duration = Duration::from_millis(25);
const WAIT_EXIT: WaitIdOptions = WaitIdOptions::EXITED.union(WaitIdOptions::NOHANG);
const OBSERVE_EXIT: WaitIdOptions = WAIT_EXIT.union(WaitIdOptions::NOWAIT);

// Spawn and registration share the reaper's lock. Once a caller has reaped its child,
// the old pidfd no longer refers to a waitable child even if that number is reused.
static DIRECT: LazyLock<Mutex<HashMap<Pid, Option<OwnedFd>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    spawn_with(|| command.spawn())
}

pub(crate) fn spawn_with(start: impl FnOnce() -> io::Result<Child>) -> io::Result<Child> {
    let mut direct = super::lock(&DIRECT);
    if direct.len() >= 64 {
        prune(&mut direct);
    }
    let child = start()?;
    let pid = Pid::from_child(&child);
    // Even without another descriptor, keep the PID protected until the kernel says it
    // is no longer a child or its next registered spawn replaces this entry.
    direct.insert(pid, pidfd_open(pid, PidfdFlags::empty()).ok());
    Ok(child)
}

/// Capture both streams of a helper while leaving its status with the caller.
pub fn output(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn(command)?.wait_with_output()
}

/// Stop an optional direct child and give its wait to the ordinary subreaper.
/// The caller must run a reaper or confirm no children remain at teardown.
pub fn abandon(mut child: Child) {
    let pid = Pid::from_child(&child);
    let mut direct = super::lock(&DIRECT);
    let _ = child.kill();
    direct.remove(&pid);
}

fn prune(direct: &mut HashMap<Pid, Option<OwnedFd>>) {
    direct.retain(|pid, fd| {
        !retired(
            fd.as_ref()
                .map_or(WaitId::Pid(*pid), |fd| WaitId::PidFd(fd.as_fd())),
        )
    });
}

fn retired(id: WaitId<'_>) -> bool {
    matches!(waitid(id, OBSERVE_EXIT), Err(Errno::CHILD))
}

/// Holds the SIGCHLD wakeup for the worker. A catch-up interval covers coalesced
/// signals and children skipped by a concurrent kernel child-list traversal.
pub struct Reaper(SigId);

impl Reaper {
    pub fn start() -> Result<Self, String> {
        super::tree::become_subreaper()?;
        Self::listen()
            .map_err(|error| format!("fastgate could not start its adopted child reaper: {error}"))
    }

    fn listen() -> io::Result<Self> {
        let (receive, send) = UnixStream::pair()?;
        receive.set_read_timeout(Some(CATCH_UP))?;
        let guard = Self(low_level::pipe::register(SIGCHLD, send)?);
        std::thread::Builder::new()
            .name("fastgate reaper".into())
            .spawn(move || watch(receive))?;
        Ok(guard)
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        // Releasing the handler's socket wakes the receiver and lets its thread end.
        low_level::unregister(self.0);
    }
}

fn watch(mut receive: UnixStream) {
    let mut wake = [0; 256];
    loop {
        let _ = sweep();
        match receive.read(&mut wake) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }
}

/// The listing supplies candidates only. An empty listing does not prove retirement.
fn candidates() -> io::Result<HashSet<Pid>> {
    let mut candidates = HashSet::new();
    let mut listed = false;
    for task in std::fs::read_dir("/proc/self/task")? {
        let path = task?.path().join("children");
        let children = match std::fs::read_to_string(path) {
            Ok(children) => children,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        listed = true;
        candidates.extend(
            children
                .split_whitespace()
                .filter_map(|raw| Pid::from_raw(raw.parse().ok()?)),
        );
    }
    if !listed {
        // Some kernels omit the per-thread children file. The full scan is
        // still only a source of candidates for a pidfd wait.
        candidates.extend(super::tree::zombie_children());
    }
    Ok(candidates)
}

pub(super) fn sweep() -> io::Result<()> {
    let candidates = candidates()?;
    let Ok(mut direct) = DIRECT.try_lock() else {
        return Ok(());
    };
    let end = Instant::now() + SWEEP_BUDGET;
    prune(&mut direct);
    for pid in candidates {
        if Instant::now() >= end {
            break;
        }
        if !direct.contains_key(&pid) {
            reap(pid)?;
        }
    }
    Ok(())
}

fn reap(pid: Pid) -> io::Result<()> {
    let fd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(Errno::SRCH) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let status = super::writes::reaping(|| waitid(WaitId::PidFd(fd.as_fd()), WAIT_EXIT));
    match status {
        Ok(_) | Err(Errno::CHILD | Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn no_children() -> Result<bool, String> {
    if retired(WaitId::All) {
        return Ok(true);
    }
    sweep().map_err(|error| format!("the subreaper could not drain adopted children: {error}"))?;
    match waitid(WaitId::All, OBSERVE_EXIT) {
        Err(Errno::CHILD) => Ok(true),
        Ok(_) | Err(Errno::INTR) => Ok(false),
        Err(error) => Err(format!(
            "the subreaper could not check for children: {error}"
        )),
    }
}
