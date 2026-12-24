//! Linux bodies: a birth is the start time in `/proc/<pid>/stat` on the boot the boot ID names, and
//! a pidfd pins a process for a wait. Each read goes through the bounded reader, so a stalled
//! `/proc` read cannot outlast its caller's cutoff.

use super::{Ancestor, Birth, BootToken, Identity, Woke};
use crate::bounded_io;
use crate::proc;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal};
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The kernel boot ID, which is constant for the process lifetime. A read that fails or times out
/// is not cached, so a later read with a longer deadline can still succeed. A value without a
/// UUID's shape is an error, because a wrong ID would match records from another boot.
pub fn boot_id() -> io::Result<&'static str> {
    static ID: OnceLock<String> = OnceLock::new();
    cached_boot_id(&ID, || {
        let id = bounded_io::text(Path::new(proc::BOOT_ID))?
            .trim()
            .to_owned();
        if super::is_uuid(&id) {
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

/// Sends `sig` to process `pid`, and says whether it was sent. `is_it` is asked after the pidfd is
/// open, so what it reads belongs to the process the pidfd holds; a signal goes out only on its yes.
/// A process that is gone gets none, and that is no error. `failed` words a signal that could not be
/// sent, such as "could not be killed".
pub fn signal_pinned(
    pid: u32,
    sig: Signal,
    failed: &str,
    is_it: impl FnOnce(&OwnedFd) -> Result<bool, String>,
) -> Result<bool, String> {
    let named = i32::try_from(pid).ok().and_then(Pid::from_raw);
    let named = named.ok_or_else(|| format!("{pid} is no process ID"))?;
    let pinned = match rustix::process::pidfd_open(named, PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(Errno::SRCH) => return Ok(false),
        Err(e) => return Err(format!("process {pid} cannot be pinned: {e}")),
    };
    if !is_it(&pinned)? {
        return Ok(false);
    }
    match rustix::process::pidfd_send_signal(&pinned, sig) {
        Ok(()) => Ok(true),
        Err(Errno::SRCH) => Ok(false),
        Err(e) => Err(format!("process {pid} {failed}: {e}")),
    }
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
        Err(Errno::INTR) => Ok(false),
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

/// Each process is read as the walk reaches it.
pub(super) struct Processes;

impl Processes {
    pub(super) fn now() -> io::Result<Self> {
        Ok(Self)
    }

    /// The parent of `child`. `None` at the top, and for one that is gone or hidden.
    pub(super) fn above(&self, child: u32) -> io::Result<Option<Ancestor>> {
        let stat = |pid| stat_text(pid, bounded_io::text).map_err(io::Error::other);
        let Some(of_child) = stat(child)? else {
            return Ok(None);
        };
        let parent = proc::Stat::parse(&of_child).and_then(|fields| fields.parent::<u32>());
        let pid = parent.ok_or_else(|| io::Error::other(format!("process {child}: no parent")))?;
        if pid == 0 {
            return Ok(None);
        }
        Ok(stat(pid)?.map(|of_parent| Ancestor {
            pid,
            program: proc::command_name(&of_parent).unwrap_or_default().into(),
        }))
    }
}

pub(super) fn same_boot(token: &BootToken) -> Option<bool> {
    boot_id().ok().map(|id| id == token.as_str())
}

/// A pidfd taken while the process still had its recorded birth, or nothing once it is gone.
pub(super) struct Waiter(Option<OwnedFd>);

impl Waiter {
    pub(super) fn new(who: &Identity) -> io::Result<Self> {
        let pinned = Self::pin(who.pid)?;
        if pinned.0.is_none() {
            return Ok(pinned);
        }
        // The pidfd now holds the ID, so the birth read next belongs to the pinned process.
        match who.alive() {
            super::Alive::Yes => Ok(pinned),
            super::Alive::No => Ok(Self(None)),
            super::Alive::Unknown(why) => Err(io::Error::other(why)),
        }
    }

    /// A pidfd on whatever process holds `pid` now.
    pub(super) fn pin(pid: u32) -> io::Result<Self> {
        let Some(p) = Pid::from_raw(pid as i32) else {
            return Err(io::Error::other(format!("{pid} is no process ID")));
        };
        match rustix::process::pidfd_open(p, PidfdFlags::empty()) {
            Ok(fd) => Ok(Self(Some(fd))),
            Err(Errno::SRCH) => Ok(Self(None)),
            Err(e) => Err(e.into()),
        }
    }

    /// Waits for the exit, and with `stops` also for the request to end this process.
    pub(super) fn wait(&self, deadline: Instant, stops: bool) -> io::Result<Woke> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let Some(pinned) = &self.0 else {
            return Ok(Woke::Exited);
        };
        let stop = stops.then(crate::stop::event).flatten();
        let mut fds = vec![PollFd::new(pinned, PollFlags::IN)];
        fds.extend(stop.map(|stop| PollFd::new(stop, PollFlags::IN)));
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = Timespec::try_from(left).map_err(io::Error::other)?;
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) | Err(Errno::INTR) if Instant::now() >= deadline => return Ok(Woke::Late),
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) if fds[0].revents().is_empty() => return Ok(Woke::Stop),
                Ok(_) => return Ok(Woke::Exited),
                Err(e) => return Err(e.into()),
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
        assert!(crate::process::is_uuid(id));
        assert!(std::ptr::eq(id, boot_id().expect("again")));
    }

    #[test]
    fn a_signal_goes_only_to_a_process_its_check_named() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let pid = child.id();
        let sent = |answer: Result<bool, String>| {
            signal_pinned(pid, Signal::KILL, "could not be killed", |_| answer)
        };
        assert_eq!(sent(Ok(false)), Ok(false));
        assert_eq!(sent(Err("unread".into())), Err("unread".into()));
        assert!(
            child.try_wait().expect("status").is_none(),
            "no signal was sent"
        );
        assert_eq!(sent(Ok(true)), Ok(true));
        child.wait().expect("reaped");
        assert_eq!(
            sent(Ok(true)),
            Ok(false),
            "a process that is gone gets none"
        );
        assert!(signal_pinned(u32::MAX, Signal::KILL, "", |_| Ok(true)).is_err());
    }

    #[test]
    fn a_gone_process_has_no_stat_and_no_start_time() {
        assert_eq!(stat_text(i32::MAX as u32, bounded_io::text), Ok(None));
        assert_eq!(start_ticks(i32::MAX as u32), None);
        assert!(start_ticks(std::process::id()).is_some());
    }
}
