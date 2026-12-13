//! Processes: a process's start time, whether it holds a file open, and ending a process group
//! without systemd.
//!
//! On Linux a start time is the clock ticks since boot that `/proc` gives, and a process is pinned
//! and signalled through a pidfd. Elsewhere a start time is the birth the platform names, folded
//! into one number, a process is pinned by a wait on its exit, and no signal can be sent through a
//! pin, so a signal fails rather than risk a process that took a reused ID.

#[cfg(target_os = "linux")]
use fastgate_base::proc;
#[cfg(target_os = "linux")]
use fastgate_base::process::linux as process;

/// A process held so that its ID cannot name another one while the hold lives: a pidfd on Linux,
/// a wait on its exit elsewhere.
#[cfg(target_os = "linux")]
pub(crate) type Pinned = rustix::fd::OwnedFd;
#[cfg(not(target_os = "linux"))]
pub(crate) type Pinned = fastgate_base::process::ExitWaiter;

#[cfg(target_os = "linux")]
pub(crate) use rustix::process::Signal;

/// The signals the queue sends. No platform but Linux can send one through a pin.
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Signal(&'static str);

#[cfg(not(target_os = "linux"))]
impl Signal {
    pub(crate) const TERM: Self = Self("SIGTERM");
    pub(crate) const KILL: Self = Self("SIGKILL");
    pub(crate) const USR1: Self = Self("SIGUSR1");
}

#[cfg(target_os = "macos")]
impl Signal {
    /// The Unix signal this names.
    fn unix(self) -> Option<rustix::process::Signal> {
        [
            (Self::TERM, rustix::process::Signal::TERM),
            (Self::KILL, rustix::process::Signal::KILL),
            (Self::USR1, rustix::process::Signal::USR1),
        ]
        .into_iter()
        .find_map(|(named, unix)| (named == self).then_some(unix))
    }
}

/// This process's ID and start time, as a record names its holder. A start time that cannot be
/// read is an error, because without it the record could name a later process with its ID.
#[cfg(target_os = "linux")]
pub fn this_process() -> fastgate_diag::Result<(u32, u64)> {
    let pid = std::process::id();
    let start = start_of(pid)
        .ok_or_else(|| super::unreadable(&proc::stat_path("self"), "no start time"))?;
    Ok((pid, start))
}

/// This process's ID and start time, as a record names its holder.
#[cfg(not(target_os = "linux"))]
pub fn this_process() -> fastgate_diag::Result<(u32, u64)> {
    let me = fastgate_base::process::Identity::this()
        .map_err(|e| super::unreadable(std::path::Path::new("this process"), &e.to_string()))?;
    Ok((me.pid, stamp(&me.birth)))
}

/// Why this process could not name itself, in the words [`this_process`] gives.
#[cfg(target_os = "linux")]
pub fn unnamed_self(_why: &str) -> Box<fastgate_diag::Diagnostic> {
    super::unreadable(&proc::stat_path("self"), "no start time")
}

/// Why this process could not name itself, in the words [`this_process`] gives.
#[cfg(not(target_os = "linux"))]
pub fn unnamed_self(why: &str) -> Box<fastgate_diag::Diagnostic> {
    super::unreadable(std::path::Path::new("this process"), why)
}

/// A process's start time in clock ticks since boot, or `None` when it is gone.
#[cfg(target_os = "linux")]
pub fn start_of(pid: u32) -> Option<u64> {
    process::start_ticks(pid)
}

/// A process's birth as one number, or `None` when it is gone or cannot be read.
#[cfg(not(target_os = "linux"))]
pub fn start_of(pid: u32) -> Option<u64> {
    let who = fastgate_base::process::Identity::of(pid).ok()??;
    Some(stamp(&who.birth))
}

/// A birth as one number that changes when the ID passes to another process: the start in
/// microseconds on macOS, the creation time in 100 ns units on Windows.
#[cfg(not(target_os = "linux"))]
fn stamp(birth: &fastgate_base::process::Birth) -> u64 {
    use fastgate_base::process::Birth;
    match birth {
        Birth::LinuxTicks { ticks, .. } => *ticks,
        Birth::Darwin {
            start_sec,
            start_usec,
        } => start_sec
            .saturating_mul(1_000_000)
            .saturating_add(*start_usec),
        Birth::Windows { creation } => *creation,
    }
}

/// The exit status as one number, the way an acknowledgement records it: the raw wait status on
/// Unix, the exit code on Windows.
pub(crate) fn status_raw(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.into_raw()
    }
    #[cfg(windows)]
    {
        status.code().unwrap_or(-1)
    }
}

/// The error a step past its deadline gives: the system's own timed-out error.
pub(crate) fn timed_out() -> std::io::Error {
    #[cfg(unix)]
    {
        rustix::io::Errno::TIMEDOUT.into()
    }
    #[cfg(windows)]
    {
        std::io::ErrorKind::TimedOut.into()
    }
}

/// The exit status [`status_raw`] recorded.
pub(crate) fn status_from_raw(raw: i32) -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(raw)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(raw as u32)
    }
}

/// The signal that ended a process, where the platform ends processes by signal.
pub(crate) fn ending_signal(status: std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    }
    #[cfg(windows)]
    {
        let _ = status;
        None
    }
}

/// The process group this process is in, where the platform has process groups.
pub(crate) fn own_group() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(rustix::process::getpgrp().as_raw_nonzero().get() as u32)
    }
    #[cfg(windows)]
    {
        None
    }
}

/// Makes `cmd` start a launcher that leads a process group of its own. On Linux the group is made
/// at the start. On macOS the launcher makes a session of its own instead, because a process that
/// already leads a group cannot. On Windows the launcher starts in a console process group of its
/// own, so the console's Ctrl-C reaches the starter, which asks the launcher to stop through the
/// run's cancel mark, and never the launcher directly.
pub(crate) fn start_in_own_group(cmd: &mut std::process::Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(target_os = "macos")]
    let _ = cmd;
}

/// Checks that this launcher leads a process group of its own, making it first where the start
/// could not: on macOS a launcher makes a session of its own, which a group leader cannot.
#[cfg(target_os = "linux")]
pub(crate) fn lead_own_group() -> Result<(), String> {
    let (group, me) = (rustix::process::getpgrp(), rustix::process::getpid());
    match group == me {
        true => Ok(()),
        false => Err("the launcher does not lead a process group of its own".into()),
    }
}

/// Checks that this launcher leads a process group of its own, making it first where the start
/// could not: on macOS a launcher makes a session of its own, which a group leader cannot.
#[cfg(target_os = "macos")]
pub(crate) fn lead_own_group() -> Result<(), String> {
    match rustix::process::setsid() {
        Ok(_) | Err(rustix::io::Errno::PERM) => {}
        Err(e) => {
            return Err(format!(
                "the launcher could not make a session of its own: {e}"
            ));
        }
    }
    let (group, me) = (rustix::process::getpgrp(), rustix::process::getpid());
    match group == me {
        true => Ok(()),
        false => Err("the launcher does not lead a process group of its own".into()),
    }
}

/// A Windows launcher leads no group: it stays outside the run Job it makes, and that Job holds
/// the run's whole tree.
#[cfg(windows)]
pub(crate) fn lead_own_group() -> Result<(), String> {
    Ok(())
}

/// Whether process `pid` is alive and is the one that started at `start`.
pub fn same_process(pid: u32, start: u64) -> bool {
    start_of(pid) == Some(start)
}

/// Whether the process that asked for a run still runs. One that cannot be read counts as running.
pub(crate) fn starter_runs(who: &fastgate_schedule::model::Who) -> bool {
    running(who.pid, who.pid_start) != Ok(false)
}

#[cfg(target_os = "linux")]
pub(crate) fn running(pid: u32, start: u64) -> Result<bool, String> {
    crate::machine::units::group::members::leader_running(pid, start)
}

/// Whether process `pid` runs and is the one born at `start`; a `start` of 0 takes any process
/// with the ID. A process that has exited and not been reaped has no birth to read here, so it
/// does not run. A process that cannot be read is an error, never a guess.
#[cfg(not(target_os = "linux"))]
pub(crate) fn running(pid: u32, start: u64) -> Result<bool, String> {
    match fastgate_base::process::Identity::of(pid) {
        Ok(Some(now)) => Ok(start == 0 || stamp(&now.birth) == start),
        Ok(None) => Ok(false),
        Err(e) => Err(format!("process {pid} cannot be read: {e}")),
    }
}

/// Whether the process group a run's launcher led, `pid` started at `start`, still has a process.
/// Linux never hands out a process ID that is still a group's ID, so while the group exists its ID
/// is the run's; a leader alive under another start time means the group ended and the ID was
/// reused. A probe that fails is unknown. A `start` of 0 is a start time that could not be read
/// when the group was recorded, so the group's being there is all that can be told. Once the group
/// is gone, a process the launcher's `ledger` named, or one descended from it, still counts.
pub fn group_presence(
    pid: u32,
    start: u64,
    ledger: Option<&std::path::Path>,
) -> fastgate_exec::isolation::handle::Presence {
    crate::machine::units::group::members::presence(pid, start, ledger)
}

/// Check a process group for live members. Callers must hold the group's identity across the
/// check. An unreaped group leader keeps its ID reserved even after it exits.
pub fn group_has_live_members(group: u32) -> Result<bool, String> {
    crate::machine::units::group::members::has_live_members(group)
}

/// A pidfd for process `pid`, which names that process and no other for as long as it is open.
#[cfg(target_os = "linux")]
pub fn pin(pid: u32) -> Result<Pinned, String> {
    process::pin(pid)
}

/// A wait on the exit of the process that holds `pid` now, checked against its birth, so a
/// process that took a reused ID never answers for it.
#[cfg(not(target_os = "linux"))]
pub fn pin(pid: u32) -> Result<Pinned, String> {
    let who = fastgate_base::process::Identity::of(pid)
        .map_err(|e| format!("process {pid} cannot be pinned: {e}"))?
        .ok_or_else(|| format!("process {pid} cannot be pinned: it is gone"))?;
    fastgate_base::process::ExitWaiter::new(&who)
        .map_err(|e| format!("process {pid} cannot be pinned: {e}"))
}

/// Waits up to `wait` for the pinned process to exit, without reaping it, and says whether it has.
#[cfg(target_os = "linux")]
pub fn exited_within(pidfd: &Pinned, wait: std::time::Duration) -> Result<bool, String> {
    process::exited_within(pidfd, wait)
}

/// Waits up to `wait` for the pinned process to exit, without reaping it, and says whether it has.
#[cfg(not(target_os = "linux"))]
pub fn exited_within(pinned: &Pinned, wait: std::time::Duration) -> Result<bool, String> {
    pinned
        .wait(std::time::Instant::now() + wait)
        .map_err(|e| format!("a pinned process could not be waited for: {e}"))
}

/// Sends `sig` to the pinned process. A process that is gone is not an error.
#[cfg(target_os = "linux")]
pub(crate) fn send(pidfd: &Pinned, sig: Signal) -> Result<(), String> {
    match rustix::process::pidfd_send_signal(pidfd, sig) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// No signal can be sent through a pin on this platform.
#[cfg(not(target_os = "linux"))]
pub(crate) fn send(pinned: &Pinned, sig: Signal) -> Result<(), String> {
    let _ = pinned;
    Err(no_signal(sig))
}

#[cfg(not(target_os = "linux"))]
fn no_signal(sig: Signal) -> String {
    format!(
        "{} cannot be sent to a pinned process on this platform",
        sig.0
    )
}

/// Sends SIGTERM to the process `pid` that started at `start`, through a pidfd, so a process ID
/// reused since the record was written is never signalled. `Ok(false)` when it is gone.
pub fn signal_pinned(pid: u32, start: u64) -> Result<bool, String> {
    signal_identity(pid, start, Signal::TERM)
}

/// Signals the process `pid` born at `start`. No handle pins a process here, so its birth is read
/// just before the signal: a process that ended and whose ID was handed out again inside that
/// window is the one case this cannot rule out. A start of 0 names no birth, so nothing is sent.
#[cfg(target_os = "macos")]
pub(crate) fn signal_identity(pid: u32, start: u64, sig: Signal) -> Result<bool, String> {
    let number = sig.unix().ok_or_else(|| no_signal(sig))?;
    if start == 0 || !running(pid, start)? {
        return Ok(false);
    }
    let p = rustix::process::Pid::from_raw(pid as i32).ok_or(format!("{pid} is no process ID"))?;
    match rustix::process::kill_process(p, number) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(e) => Err(format!("process {pid} could not be signalled: {e}")),
    }
}

/// No signal can be sent through a pin on this platform, so none reaches a recorded process.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn signal_identity(pid: u32, start: u64, sig: Signal) -> Result<bool, String> {
    let _ = (pid, start);
    Err(no_signal(sig))
}

#[cfg(target_os = "linux")]
pub(crate) fn signal_identity(pid: u32, start: u64, sig: Signal) -> Result<bool, String> {
    let p = rustix::process::Pid::from_raw(pid as i32).ok_or(format!("{pid} is no process ID"))?;
    let pinned = match rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(false),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    if !crate::machine::units::group::members::leader_running(pid, start)? || start == 0 {
        return Ok(false);
    }
    match rustix::process::pidfd_send_signal(&pinned, sig) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(e) => Err(format!("process {pid} could not be signalled: {e}")),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_itself() {
        let (pid, start) = this_process().expect("its own start time");
        assert!(same_process(pid, start));
        assert!(!same_process(pid, start + 1));
    }

    /// A starter is running only under its own start time, and a reaped one is not running.
    #[test]
    fn a_starter_runs_only_as_the_process_born_at_its_start() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let start = start_of(pid).expect("start");
        assert_eq!(running(pid, start), Ok(true));
        assert_eq!(
            running(pid, 0),
            Ok(true),
            "no start time takes the ID alone"
        );
        assert_eq!(
            running(pid, start + 1),
            Ok(false),
            "another start is another process"
        );
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(running(pid, start), Ok(false));
    }

    // Group presence reads /proc, which only Linux has.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_group_recorded_with_no_start_time_is_there_while_it_runs() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("sleep");
        let presence = group_presence(child.id(), 0, None);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(presence, crate::store::Presence::Present);
    }

    #[test]
    fn a_process_is_signalled_only_while_it_is_the_recorded_one() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let start = start_of(pid).expect("start");
        assert_eq!(
            signal_pinned(pid, start + 1),
            Ok(false),
            "a different start time is another process"
        );
        assert_eq!(signal_pinned(pid, start), Ok(true));
        let status = child.wait().expect("waits");
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(15)
        );
        assert_eq!(signal_pinned(pid, start), Ok(false), "gone");
    }
}
