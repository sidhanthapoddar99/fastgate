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
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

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

pub(super) fn exit_code(raw: i32) -> Option<i32> {
    ExitStatus::from_raw(raw).code()
}

pub(super) fn cancel(pid: u32) -> bool {
    signal::kill(Pid::from_raw(pid as i32), Signal::SIGTERM).is_ok()
}

pub(super) fn supervise(
    command: &mut Command,
    cap: Duration,
    grace: Duration,
) -> io::Result<Outcome> {
    crate::isolation::group::tree::become_subreaper().map_err(io::Error::other)?;
    let (mut cancelled, cancellation) = std::os::unix::net::UnixStream::pair()?;
    let _cancel =
        signal_hook::low_level::pipe::register(signal_hook::consts::SIGTERM, cancellation)?;
    let (mut child_exited, notify_exit) = std::os::unix::net::UnixStream::pair()?;
    child_exited.set_nonblocking(true)?;
    let _notify =
        signal_hook::low_level::pipe::register(signal_hook::consts::SIGCHLD, notify_exit)?;
    let started = Instant::now();
    let deadline = started
        .checked_add(cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))?;
    if !super::parent_present()? {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let child = command.process_group(0).spawn()?;
    let pid = Pid::from_raw(child.id() as i32);
    let ended = wait(pid, &cancelled, &mut child_exited, deadline);
    let wall = started.elapsed();
    let (timed_out, interrupted) = match ended {
        Ok(ended) => ended,
        Err(error) => {
            finish(pid, true)?;
            return Err(error);
        }
    };
    let escaped = if timed_out || interrupted {
        false
    } else {
        match retire(pid, &mut cancelled, grace) {
            Ok(escaped) => escaped,
            Err(error) => {
                finish(pid, true)?;
                return Err(error);
            }
        }
    };
    let (raw_status, remaining) = finish(pid, timed_out || interrupted || escaped)?;
    if interrupted {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the case supervisor was cancelled",
        ));
    }
    let (cpu, peak_bytes) = super::unix_usage();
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

fn wait(
    pid: Pid,
    cancelled: &std::os::unix::net::UnixStream,
    child_exited: &mut std::os::unix::net::UnixStream,
    deadline: Instant,
) -> io::Result<(bool, bool)> {
    let fd = pidfd_open(
        RustPid::from_raw(pid.as_raw()).expect("child PID"),
        PidfdFlags::empty(),
    )?;
    // A test may wait for one of its own daemon helpers to be reaped. Reap adopted
    // exits as they happen while leaving the direct child's status with wait_leader.
    let control = std::io::stdin();
    loop {
        let mut fds = [
            PollFd::new(&fd, PollFlags::IN),
            PollFd::new(cancelled, PollFlags::IN),
            PollFd::new(&*child_exited, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        let timeout = Timespec::try_from(deadline.saturating_duration_since(Instant::now()))
            .map_err(io::Error::other)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Ok((true, false)),
            Ok(_) if !fds[1].revents().is_empty() || !fds[3].revents().is_empty() => {
                return Ok((false, true));
            }
            Ok(_) if fds[0].revents().contains(PollFlags::IN) => return Ok((false, false)),
            Ok(_) if fds[2].revents().contains(PollFlags::IN) => {
                let _ = child_exited.read(&mut [0; 128]);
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
    cancelled: &mut std::os::unix::net::UnixStream,
    grace: Duration,
) -> io::Result<bool> {
    let deadline = Instant::now() + grace;
    cancelled.set_nonblocking(true)?;
    loop {
        let others = children(pid)?;
        if others.is_empty() {
            return Ok(false);
        }
        if Instant::now() >= deadline {
            return Ok(true);
        }
        if cancelled.read(&mut [0]).is_ok() || !super::parent_present()? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "interrupted while retiring descendants",
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn children(leader: Pid) -> io::Result<Vec<Pid>> {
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
