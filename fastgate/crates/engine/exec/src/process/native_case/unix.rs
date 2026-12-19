mod stop;

use super::Outcome;
use nix::errno::Errno;
use nix::sys::{
    signal::{self, Signal},
    wait::{Id, WaitPidFlag, WaitStatus, waitid},
};
use nix::unistd::Pid;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid as RustPid, PidfdFlags, pidfd_open};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};
use stop::{stop_adopted_politely, stop_politely};

pub(super) fn verify_allocation(path: Option<&std::path::Path>) -> io::Result<()> {
    if let Some(path) = path {
        let own = std::fs::read_to_string("/proc/self/cgroup")?;
        if !own.lines().any(|line| {
            line.strip_prefix("0::/").is_some_and(|part| {
                std::path::Path::new("/sys/fs/cgroup")
                    .join(part)
                    .starts_with(path)
            })
        }) {
            return Err(io::Error::other(
                "case workers are outside their queue allocation",
            ));
        }
    }
    Ok(())
}

pub(super) fn cancel(pid: u32) -> bool {
    signal::kill(Pid::from_raw(pid as i32), Signal::SIGTERM).is_ok()
}

/// What a supervisor watches besides its case: a stop sent as SIGTERM, and its children's exits.
/// Installed once per supervisor, which is then the subreaper of everything its cases leave.
pub(super) struct Watch {
    cancelled: UnixStream,
    child_exited: UnixStream,
}

impl Watch {
    pub(super) fn install() -> io::Result<Self> {
        crate::isolation::group::tree::become_subreaper().map_err(io::Error::other)?;
        let (cancelled, cancellation) = UnixStream::pair()?;
        cancelled.set_nonblocking(true)?;
        signal_hook::low_level::pipe::register(signal_hook::consts::SIGTERM, cancellation)?;
        let (child_exited, notify_exit) = UnixStream::pair()?;
        child_exited.set_nonblocking(true)?;
        signal_hook::low_level::pipe::register(signal_hook::consts::SIGCHLD, notify_exit)?;
        Ok(Self {
            cancelled,
            child_exited,
        })
    }

    /// Waits between cases until the parent writes or closes its end. A stop that comes first is
    /// an error, so the supervisor ends.
    pub(super) fn idle(&self, control: BorrowedFd<'_>) -> io::Result<()> {
        loop {
            let mut fds = [
                PollFd::new(&control, PollFlags::IN),
                PollFd::new(&self.cancelled, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) if !fds[1].revents().is_empty() => {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "the case supervisor was cancelled",
                    ));
                }
                Ok(_) if !fds[0].revents().is_empty() => return Ok(()),
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// The usage of every child this process has reaped so far, before a case starts.
pub(super) type Usage = (Option<Duration>, Option<u64>);

pub(super) fn supervise(
    command: &mut Command,
    cap: Duration,
    grace: Duration,
) -> io::Result<Outcome> {
    let mut watch = Watch::install()?;
    let control = std::io::stdin();
    let case = Limits { cap, grace };
    run_case(
        &mut watch,
        control.as_fd(),
        || command.process_group(0).spawn(),
        case,
        None,
    )
}

/// The time a case may run, and how long its descendants may outlive its leader.
pub(super) struct Limits {
    pub(super) cap: Duration,
    pub(super) grace: Duration,
}

enum CancelKind {
    Polite,
    Hard,
}

enum Ended {
    Exited,
    TimedOut,
    Cancelled(CancelKind),
}

enum Retired {
    Clean,
    Escaped,
    Cancelled(CancelKind),
}

fn cancelled_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "the case supervisor was cancelled",
    )
}

pub(super) fn drain_pipe(pipe: &mut UnixStream) {
    let mut buf = [0; 128];
    while matches!(pipe.read(&mut buf), Ok(n) if n > 0) {}
}

fn pending_cancel(cancelled: &mut UnixStream) -> bool {
    let mut buf = [0; 1];
    match cancelled.read(&mut buf) {
        Ok(n) if n > 0 => {
            drain_pipe(cancelled);
            true
        }
        _ => false,
    }
}

/// Runs one case to its end and retires every process it left, so this process has no child when
/// it returns `Ok`. `spawn` starts the case as the leader of its own process group. With `before`,
/// this supervisor ran earlier cases: the CPU is what this case added, and the peak is known only
/// where this case raised it.
pub(super) fn run_case(
    watch: &mut Watch,
    control: BorrowedFd<'_>,
    spawn: impl FnOnce() -> io::Result<std::process::Child>,
    limits: Limits,
    before: Option<Usage>,
) -> io::Result<Outcome> {
    let Limits { cap, grace } = limits;
    let started = Instant::now();
    let deadline = started
        .checked_add(cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    if !super::parent_present_on(control)? || pending_cancel(&mut watch.cancelled) {
        return Err(cancelled_error());
    }
    let child = spawn()?;
    let pid = Pid::from_raw(child.id() as i32);
    let pidfd = pidfd_open(
        RustPid::from_raw(pid.as_raw()).expect("child PID"),
        PidfdFlags::empty(),
    )
    .inspect_err(|_| {
        let _ = finish(pid, true);
    })?;
    let ended = wait(
        pid,
        pidfd.as_fd(),
        control,
        &mut watch.cancelled,
        &mut watch.child_exited,
        deadline,
    );
    let wall = started.elapsed();
    let timed_out = match ended {
        Ok(Ended::Exited) => false,
        Ok(Ended::TimedOut) => true,
        Ok(Ended::Cancelled(kind)) => {
            return cancel_running(
                pid,
                pidfd.as_fd(),
                control,
                &mut watch.child_exited,
                deadline,
                kind,
            );
        }
        Err(error) => {
            finish(pid, true)?;
            return Err(error);
        }
    };
    let escaped = if timed_out {
        false
    } else {
        match retire(
            pid,
            control,
            &mut watch.cancelled,
            &mut watch.child_exited,
            grace,
        ) {
            Ok(Retired::Clean) => false,
            Ok(Retired::Escaped) => true,
            Ok(Retired::Cancelled(kind)) => {
                return cancel_adopted(pid, control, &mut watch.child_exited, deadline, kind);
            }
            Err(error) => {
                finish(pid, true)?;
                return Err(error);
            }
        }
    };
    let (raw_status, remaining) = finish(pid, timed_out || escaped)?;
    let (cpu, peak_bytes) = usage_since(before);
    Ok(Outcome {
        cpu,
        peak_bytes,
        raw_status,
        wall,
        timed_out,
        leaked: escaped || remaining,
        survivors: false,
    })
}

/// What the children reaped since `before` used. CPU time adds up, so its share is exact. The
/// peak is a running maximum over every child ever reaped, so a case's own peak is known only
/// when it rose past every earlier case's; otherwise it cannot be told apart and is unknown.
fn usage_since(before: Option<Usage>) -> Usage {
    share(super::unix_usage(), before)
}

fn share((cpu, peak): Usage, before: Option<Usage>) -> Usage {
    let Some((cpu_before, peak_before)) = before else {
        return (cpu, peak);
    };
    (
        cpu.zip(cpu_before)
            .and_then(|(now, then)| now.checked_sub(then)),
        peak.zip(peak_before)
            .and_then(|(now, then)| (now > then).then_some(now)),
    )
}

fn cancel_running(
    pid: Pid,
    pidfd: BorrowedFd<'_>,
    control: BorrowedFd<'_>,
    child_exited: &mut UnixStream,
    deadline: Instant,
    kind: CancelKind,
) -> io::Result<Outcome> {
    let clean = match kind {
        CancelKind::Hard => false,
        CancelKind::Polite => stop_politely(pid, pidfd, control, child_exited, deadline)
            .inspect_err(|_| {
                let _ = finish(pid, true);
            })?,
    };
    finish(pid, !clean)?;
    Err(cancelled_error())
}

fn cancel_adopted(
    pid: Pid,
    control: BorrowedFd<'_>,
    child_exited: &mut UnixStream,
    deadline: Instant,
    kind: CancelKind,
) -> io::Result<Outcome> {
    let clean = match kind {
        CancelKind::Hard => false,
        CancelKind::Polite => stop_adopted_politely(pid, control, child_exited, deadline)
            .inspect_err(|_| {
                let _ = finish(pid, true);
            })?,
    };
    finish(pid, !clean)?;
    Err(cancelled_error())
}

fn wait(
    pid: Pid,
    pidfd: BorrowedFd<'_>,
    control: BorrowedFd<'_>,
    cancelled: &mut UnixStream,
    child_exited: &mut UnixStream,
    deadline: Instant,
) -> io::Result<Ended> {
    // A test may wait for one of its own daemon helpers to be reaped. Reap adopted
    // exits as they happen while leaving the direct child's status with wait_leader.
    loop {
        let mut fds = [
            PollFd::new(&pidfd, PollFlags::IN),
            PollFd::new(&*cancelled, PollFlags::IN),
            PollFd::new(&*child_exited, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        let timeout = Timespec::try_from(deadline.saturating_duration_since(Instant::now()))
            .map_err(io::Error::other)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Ok(Ended::TimedOut),
            Ok(_) if !fds[3].revents().is_empty() => return Ok(Ended::Cancelled(CancelKind::Hard)),
            Ok(_) if !fds[1].revents().is_empty() => {
                drain_pipe(cancelled);
                return Ok(Ended::Cancelled(CancelKind::Polite));
            }
            Ok(_) if fds[0].revents().contains(PollFlags::IN) => return Ok(Ended::Exited),
            Ok(_) if fds[2].revents().contains(PollFlags::IN) => {
                drain_pipe(child_exited);
                children(pid)?;
            }
            Ok(_) => return Err(io::Error::other("case exit could not be observed")),
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn retire(
    pid: Pid,
    control: BorrowedFd<'_>,
    cancelled: &mut UnixStream,
    child_exited: &mut UnixStream,
    grace: Duration,
) -> io::Result<Retired> {
    let deadline = Instant::now() + grace;
    loop {
        drain_pipe(child_exited);
        if children(pid)?.is_empty() {
            return Ok(Retired::Clean);
        }
        if !super::parent_present_on(control)? {
            return Ok(Retired::Cancelled(CancelKind::Hard));
        }
        if pending_cancel(cancelled) {
            return Ok(Retired::Cancelled(CancelKind::Polite));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Retired::Escaped);
        }
        let timeout = Timespec::try_from(remaining).map_err(io::Error::other)?;
        let mut fds = [
            PollFd::new(&*child_exited, PollFlags::IN),
            PollFd::new(&*cancelled, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Ok(Retired::Escaped),
            Ok(_) if !fds[2].revents().is_empty() => {
                return Ok(Retired::Cancelled(CancelKind::Hard));
            }
            Ok(_) if !fds[1].revents().is_empty() => {
                drain_pipe(cancelled);
                return Ok(Retired::Cancelled(CancelKind::Polite));
            }
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

pub(super) fn children(leader: Pid) -> io::Result<Vec<Pid>> {
    let children = std::fs::read_to_string("/proc/thread-self/children")?;
    children
        .split_ascii_whitespace()
        .map(|pid| {
            pid.parse::<i32>()
                .map(Pid::from_raw)
                .map_err(io::Error::other)
        })
        .filter(|pid| !matches!(pid, Ok(pid) if *pid == leader))
        .filter_map(|pid| match pid {
            Ok(pid) => match waitid(Id::Pid(pid), WaitPidFlag::WNOHANG | WaitPidFlag::WEXITED) {
                Ok(WaitStatus::StillAlive) => Some(Ok(pid)),
                Ok(_) | Err(Errno::ECHILD) => None,
                Err(error) => Some(Err(error.into())),
            },
            Err(error) => Some(Err(error)),
        })
        .collect()
}

fn finish(pid: Pid, force: bool) -> io::Result<(i32, bool)> {
    let deadline = Instant::now() + Duration::from_secs(4);
    if force {
        // The leader's ID is pinned until wait4 consumes its status.
        match signal::killpg(pid, Signal::SIGKILL) {
            Ok(()) | Err(Errno::ESRCH) => {}
            Err(error) => return Err(error.into()),
        }
        kill_child(pid)?;
    }
    let status = wait_leader(pid, deadline)?;
    let mut found = false;
    loop {
        match waitid(Id::All, WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG) {
            Err(Errno::ECHILD) => return Ok((status, found)),
            Err(Errno::EINTR) => continue,
            Ok(WaitStatus::StillAlive) => {
                found = true;
                for adopted in children(pid)? {
                    kill_child(adopted)?;
                }
            }
            Ok(_) => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("the case's descendants did not retire"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_leader(pid: Pid, deadline: Instant) -> io::Result<i32> {
    use rustix::process::{WaitOptions, waitpid};
    let pid = RustPid::from_raw(pid.as_raw()).expect("child PID");
    loop {
        match waitpid(Some(pid), WaitOptions::NOHANG) {
            Ok(Some((_, status))) => return Ok(status.as_raw()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
            Ok(None) => return Err(io::Error::other("the case leader did not retire")),
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn kill_child(pid: Pid) -> io::Result<()> {
    // A direct child keeps its PID until this supervisor reaps it.
    match signal::kill(pid, Signal::SIGKILL) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::share;
    use std::time::Duration;

    #[test]
    fn a_later_case_keeps_its_cpu_and_a_peak_only_where_it_rose() {
        let ms = Duration::from_millis;
        assert_eq!(
            share((Some(ms(7)), Some(900)), None),
            (Some(ms(7)), Some(900)),
            "a supervisor's only case keeps its whole usage"
        );
        assert_eq!(
            share((Some(ms(7)), Some(900)), Some((Some(ms(0)), Some(0)))),
            (Some(ms(7)), Some(900)),
            "the first case on a fresh supervisor keeps its peak"
        );
        assert_eq!(
            share((Some(ms(9)), Some(900)), Some((Some(ms(7)), Some(900)))),
            (Some(ms(2)), None),
            "a peak that did not rise may be an earlier case's"
        );
        assert_eq!(
            share((Some(ms(9)), Some(1200)), Some((Some(ms(7)), Some(900)))),
            (Some(ms(2)), Some(1200)),
            "a peak that rose is this case's own"
        );
        assert_eq!(
            share((None, Some(1200)), Some((Some(ms(7)), None))),
            (None, None),
            "an unread reading leaves both unknown"
        );
    }
}
