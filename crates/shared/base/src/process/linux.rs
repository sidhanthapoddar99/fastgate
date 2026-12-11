//! Linux bodies: a birth is the start time in `/proc/<pid>/stat` on the boot the boot ID names, and
//! a pidfd pins a process for a wait. Each read goes through the bounded reader, so a stalled
//! `/proc` read cannot outlast its caller's cutoff.

use super::{Birth, BootToken, Identity};
use crate::bounded_io;
use crate::proc;
use rustix::fd::OwnedFd;
use rustix::process::{Pid, PidfdFlags};
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The kernel boot ID, which is constant for the process lifetime. A read that fails or times out
/// is not cached, so a later read with a longer deadline can still succeed. The check is the
/// loose one the queue's records were always written with.
pub fn boot_id() -> io::Result<&'static str> {
    static ID: OnceLock<String> = OnceLock::new();
    cached_boot_id(&ID, || {
        let id = bounded_io::text(Path::new(proc::BOOT_ID))?
            .trim()
            .to_owned();
        if proc::is_loose_boot_id(&id) {
            Ok(id)
        } else {
            Err(io::Error::other("invalid kernel boot ID"))
        }
    })
}

fn cached_boot_id(
    cache: &OnceLock<String>,
    read: impl FnOnce() -> io::Result<String>,
) -> io::Result<&str> {
    if let Some(id) = cache.get() {
        return Ok(id);
    }
    // Optional observers use shorter read deadlines than admission. Share the
    // stable value only, so a timed-out observer cannot poison a later read.
    let id = read()?;
    Ok(cache.get_or_init(|| id))
}

/// A process's start time in clock ticks since boot, or `None` when it is gone or unreadable.
pub fn start_ticks(pid: u32) -> Option<u64> {
    let stat = bounded_io::text(&proc::stat_path(pid)).ok()?;
    proc::Stat::parse(&stat)?.start_time()
}

/// The text of `/proc/<pid>/stat`, read with `read`. `None` once the process is gone; any other
/// failure names the file.
pub fn stat_text(
    pid: u32,
    read: impl FnOnce(&Path) -> io::Result<String>,
) -> Result<Option<String>, String> {
    let path = proc::stat_path(pid);
    match read(&path) {
        Ok(stat) => Ok(Some(stat)),
        Err(e) if proc::vanished(&e) => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A pidfd for process `pid`, which names that process and no other for as long as it is open.
pub fn pin(pid: u32) -> Result<OwnedFd, String> {
    let p = Pid::from_raw(pid as i32).ok_or(format!("{pid} is no process ID"))?;
    rustix::process::pidfd_open(p, PidfdFlags::empty())
        .map_err(|e| format!("process {pid} cannot be pinned: {e}"))
}

/// Waits up to `wait` for the pinned process to exit, without reaping it, and says whether it has.
pub fn exited_within(pidfd: &OwnedFd, wait: Duration) -> Result<bool, String> {
    use rustix::event::{PollFd, PollFlags, Timespec};
    let mut fds = [PollFd::new(pidfd, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: wait.as_secs() as i64,
        tv_nsec: i64::from(wait.subsec_nanos()),
    };
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(n) => Ok(n > 0),
        Err(rustix::io::Errno::INTR) => Ok(false),
        Err(e) => Err(format!("a pinned process could not be waited for: {e}")),
    }
}

pub(super) fn birth_of(pid: u32) -> io::Result<Option<Birth>> {
    let Some(stat) = stat_text(pid, bounded_io::text).map_err(io::Error::other)? else {
        return Ok(None);
    };
    let ticks = proc::Stat::parse(&stat)
        .and_then(|fields| fields.start_time())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: no start time", proc::stat_path(pid).display()),
            )
        })?;
    let boot = BootToken::new(boot_id()?);
    Ok(Some(Birth::LinuxTicks { ticks, boot }))
}

pub(super) fn parent_pid() -> io::Result<Option<u32>> {
    Ok(rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get() as u32))
}

pub(super) fn same_boot(token: &BootToken) -> Option<bool> {
    boot_id().ok().map(|id| id == token.as_str())
}

/// A pidfd taken while the process still had its recorded birth, or nothing once it is gone.
pub(super) struct Waiter(Option<OwnedFd>);

impl Waiter {
    pub(super) fn new(who: &Identity) -> io::Result<Self> {
        let Some(p) = Pid::from_raw(who.pid as i32) else {
            return Err(io::Error::other(format!("{} is no process ID", who.pid)));
        };
        let pinned = match rustix::process::pidfd_open(p, PidfdFlags::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::SRCH) => return Ok(Self(None)),
            Err(e) => return Err(e.into()),
        };
        // The pidfd now holds the ID, so the birth read next belongs to the pinned process.
        match who.alive() {
            super::Alive::Yes => Ok(Self(Some(pinned))),
            super::Alive::No => Ok(Self(None)),
            super::Alive::Unknown(why) => Err(io::Error::other(why)),
        }
    }

    pub(super) fn wait(&self, deadline: Instant) -> io::Result<bool> {
        let Some(pinned) = &self.0 else {
            return Ok(true);
        };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if exited_within(pinned, left).map_err(io::Error::other)? {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_out_boot_id_read_leaves_the_cache_available() {
        let cache = OnceLock::new();
        let timeout = || Err(io::Error::from(io::ErrorKind::TimedOut));
        assert_eq!(
            cached_boot_id(&cache, timeout).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            cached_boot_id(&cache, || Ok("boot".into())).unwrap(),
            "boot"
        );
        assert_eq!(cached_boot_id(&cache, timeout).unwrap(), "boot");
    }

    #[test]
    fn this_boot_is_read_once_and_has_the_boot_id_shape() {
        let id = boot_id().expect("this boot");
        assert!(proc::is_loose_boot_id(id));
        assert!(std::ptr::eq(id, boot_id().expect("again")));
    }

    #[test]
    fn a_gone_process_has_no_stat_and_no_start_time() {
        assert_eq!(stat_text(i32::MAX as u32, bounded_io::text), Ok(None));
        assert_eq!(start_ticks(i32::MAX as u32), None);
        assert!(start_ticks(std::process::id()).is_some());
    }
}
