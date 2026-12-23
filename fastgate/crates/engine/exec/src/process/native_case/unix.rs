use super::{Left, Outcome, Waiting};
use crate::process::Retire;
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

/// Supervises one case and leaves its receipt at `report`: the outcome, or, when the case gave
/// none but every process it started is shown gone, that it retired. No receipt proves nothing.
pub(super) fn supervise_into(
    report: &std::path::Path,
    command: &mut Command,
    (cap, grace): (Duration, Duration),
) -> io::Result<()> {
    match supervise(command, cap, grace) {
        Ok(outcome) => super::report::write(report, &outcome),
        Err(failed) => {
            if failed.retired {
                super::report::write_retired(report)?;
            }
            Err(failed.error)
        }
    }
}

/// Why a case gave no outcome, and whether this supervisor still showed every process it started
/// gone, so that it has no child left, as after an outcome.
#[derive(Debug)]
pub(super) struct Failed {
    pub(super) error: io::Error,
    pub(super) retired: bool,
}

impl Failed {
    /// Before the case was started, so nothing of it can live on.
    fn unstarted(error: io::Error) -> Self {
        Self {
            error,
            retired: true,
        }
    }
}

/// Ends the case at once after `error`. It retired once `finish` showed it, else it is unproven.
fn ended_after(pid: Pid, error: io::Error) -> Failed {
    match finish(pid, true) {
        Ok(_) => Failed {
            error,
            retired: true,
        },
        Err(why) => Failed {
            error: why,
            retired: false,
        },
    }
}

fn supervise(command: &mut Command, cap: Duration, grace: Duration) -> Result<Outcome, Failed> {
    let mut watch = Watch::install().map_err(Failed::unstarted)?;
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
) -> Result<Outcome, Failed> {
    let Limits { cap, grace } = limits;
    let started = Instant::now();
    let deadline = started
        .checked_add(cap)
        .ok_or_else(|| io::Error::other("case time limit overflow"))
        .map_err(Failed::unstarted)?;
    if !super::parent_present_on(control).map_err(Failed::unstarted)? {
        return Err(Failed::unstarted(io::ErrorKind::Interrupted.into()));
    }
    let child = spawn().map_err(Failed::unstarted)?;
    let pid = Pid::from_raw(child.id() as i32);
    let ended = wait(
        pid,
        control,
        &watch.cancelled,
        &mut watch.child_exited,
        deadline,
    );
    let wall = started.elapsed();
    let (timed_out, interrupted) = match ended {
        Ok(ended) => ended,
        Err(error) => return Err(ended_after(pid, error)),
    };
    let (escaped, left) = if timed_out || interrupted {
        (false, None)
    } else {
        match retire(pid, control, &mut watch.cancelled, grace) {
            Ok(retired) => (retired.0 == Retire::Killed, retired.1),
            Err(error) => return Err(ended_after(pid, error)),
        }
    };
    let (raw_status, remaining) =
        finish(pid, timed_out || interrupted || escaped).map_err(|error| Failed {
            error,
            retired: false,
        })?;
    if interrupted {
        return Err(Failed {
            error: io::Error::new(
                io::ErrorKind::Interrupted,
                "the case supervisor was cancelled",
            ),
            retired: true,
        });
    }
    let (cpu, peak_bytes) = usage_since(before);
    Ok(Outcome {
        cpu,
        peak_bytes,
        raw_status,
        wall,
        timed_out,
        leaked: escaped || remaining,
        left,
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

fn wait(
    pid: Pid,
    control: BorrowedFd<'_>,
    cancelled: &UnixStream,
    child_exited: &mut UnixStream,
    deadline: Instant,
) -> io::Result<(bool, bool)> {
    let fd = pidfd_open(
        RustPid::from_raw(pid.as_raw()).expect("child PID"),
        PidfdFlags::empty(),
    )?;
    // A test may wait for one of its own daemon helpers to be reaped. Reap adopted
    // exits as they happen while leaving the direct child's status with wait_leader. A
    // SIGCHLD can come before the kernel lists the zombie, so sweep at the run reaper's
    // catch-up too.
    let catch_up = crate::isolation::group::reaper::CATCH_UP;
    loop {
        let mut fds = [
            PollFd::new(&fd, PollFlags::IN),
            PollFd::new(cancelled, PollFlags::IN),
            PollFd::new(&*child_exited, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        let left = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(left.min(catch_up)).map_err(io::Error::other)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) if left <= catch_up => return Ok((true, false)),
            Ok(0) => {
                children(pid)?;
            }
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

/// Waits up to `grace` for what the case left to end by itself, and says whether the rest must be
/// killed.
fn retire(
    pid: Pid,
    control: BorrowedFd<'_>,
    cancelled: &mut UnixStream,
    grace: Duration,
) -> io::Result<(Retire, Option<Left>)> {
    let started = Instant::now();
    let mut waiting = Waiting::new(grace);
    cancelled.set_nonblocking(true)?;
    loop {
        let others = children(pid)?;
        if others.is_empty() {
            return Ok((Retire::Clean, waiting.over(Retire::Clean)));
        }
        waiting.look(|| {
            others
                .iter()
                .map(|pid| pid.as_raw().unsigned_abs())
                .collect()
        });
        if started.elapsed() >= grace {
            return Ok((Retire::Killed, waiting.over(Retire::Killed)));
        }
        if cancelled.read(&mut [0]).is_ok() || !super::parent_present_on(control)? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "interrupted while retiring descendants",
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Reaps every exited child but `leader`, and gives the ones still alive. The kernel hands an
/// orphan to any live thread of the subreaper, so this reads every thread's children.
fn children(leader: Pid) -> io::Result<Vec<Pid>> {
    let candidates = crate::isolation::group::reaper::candidates()?;
    candidates
        .into_iter()
        .map(|pid| Pid::from_raw(pid.as_raw_nonzero().get()))
        .filter(|pid| *pid != leader)
        .filter_map(
            |pid| match waitid(Id::Pid(pid), WaitPidFlag::WNOHANG | WaitPidFlag::WEXITED) {
                Ok(WaitStatus::StillAlive) => Some(Ok(pid)),
                Ok(_) | Err(Errno::ECHILD) => None,
                Err(error) => Some(Err(error.into())),
            },
        )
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

    /// A helper that exits while the case still runs is reaped within the run reaper's catch-up,
    /// though no SIGCHLD wakes the supervisor. It runs alone, because the sweep reaps every child
    /// of the process.
    #[test]
    fn an_exited_helper_is_reaped_while_the_case_runs_without_a_signal() {
        const ALONE: &str = "FG_TEST_SUPERVISOR_SWEEP";
        if std::env::var_os(ALONE).is_none() {
            let name = "an_exited_helper_is_reaped_while_the_case_runs_without_a_signal";
            let output = crate::rerun::again(module_path!(), name)
                .env(ALONE, "1")
                .output()
                .expect("the test alone");
            crate::rerun::passed(&output, name);
            return;
        }
        use std::os::fd::AsFd;
        use std::os::unix::net::UnixStream;
        use std::process::Command;
        use std::time::Instant;
        let mut leader = Command::new("sleep").arg("1.5").spawn().expect("leader");
        let helper = Command::new("true").spawn().expect("helper").id();
        let (cancelled, _cancel) = UnixStream::pair().unwrap();
        let (mut exited, _exit) = UnixStream::pair().unwrap();
        exited.set_nonblocking(true).unwrap();
        let (control, _parent) = UnixStream::pair().unwrap();
        let started = Instant::now();
        let watch = std::thread::spawn(move || {
            let stat = format!("/proc/{helper}/stat");
            while started.elapsed() < Duration::from_millis(1400) {
                if std::fs::metadata(&stat).is_err() {
                    return Some(started.elapsed());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        });
        let pid = nix::unistd::Pid::from_raw(leader.id() as i32);
        let deadline = started + Duration::from_secs(10);
        let ended = super::wait(pid, control.as_fd(), &cancelled, &mut exited, deadline);
        assert_eq!(ended.unwrap(), (false, false), "the leader ended");
        leader.wait().unwrap();
        let reaped = watch.join().unwrap();
        assert!(
            reaped.is_some_and(|at| at < Duration::from_secs(1)),
            "the helper stayed a zombie while the case ran: {reaped:?}"
        );
    }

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
