//! macOS bodies: a birth is `pbi_start_tvsec` and `pbi_start_tvusec` from libproc, and a kqueue
//! `NOTE_EXIT` filter wakes a wait.

use super::{Alive, Ancestor, Birth, BootToken, Identity, Woke};
use libproc::libproc::bsd_info::BSDInfo;
use libproc::libproc::proc_pid::{name, pidinfo, pidpath};
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use rustix::process::Pid;
use std::io;
use std::os::fd::AsRawFd;
use std::time::Instant;

pub(super) fn birth_of(pid: u32) -> io::Result<Option<Birth>> {
    let Some(raw) = i32::try_from(pid).ok().filter(|pid| *pid > 0) else {
        return Ok(None);
    };
    // A nonzero argument has Darwin answer for a zombie too, so a child that exited and is not yet
    // reaped keeps the birth it ran with, as its `/proc` stat keeps it on Linux.
    match pidinfo::<BSDInfo>(raw, 1) {
        Ok(info) => Ok(Some(Birth::Darwin {
            start_sec: info.pbi_start_tvsec,
            start_usec: info.pbi_start_tvusec,
        })),
        Err(_) if gone(raw) => Ok(None),
        Err(e) => Err(io::Error::other(format!(
            "process {pid} cannot be read: {e}"
        ))),
    }
}

fn gone(raw: i32) -> bool {
    Pid::from_raw(raw)
        .is_some_and(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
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

    /// The parent of `child`. `None` at the top, for one that is gone, and for a process of
    /// another user, such as the `login` under a terminal window, whose parent stays private.
    pub(super) fn above(&self, child: u32) -> io::Result<Option<Ancestor>> {
        let raw = i32::try_from(child).map_err(io::Error::other)?;
        let info = match pidinfo::<BSDInfo>(raw, 0) {
            Ok(info) => info,
            Err(_) if gone(raw) || of_another_user(raw) => return Ok(None),
            Err(e) => {
                return Err(io::Error::other(format!(
                    "process {child} cannot be read: {e}"
                )));
            }
        };
        let pid = info.pbi_ppid;
        if pid == 0 {
            return Ok(None);
        }
        let raw = i32::try_from(pid).map_err(io::Error::other)?;
        // The path of a program that was updated while it ran is not known any more.
        let program = pidpath(raw)
            .ok()
            .and_then(|path| super::program_name(path.as_ref()))
            .or_else(|| name(raw).ok())
            .unwrap_or_default();
        Ok(Some(Ancestor { pid, program }))
    }
}

fn of_another_user(raw: i32) -> bool {
    Pid::from_raw(raw)
        .is_some_and(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::PERM))
}

pub(super) fn same_boot(_token: &BootToken) -> Option<bool> {
    None
}

/// The sysctl that holds the UUID the kernel makes for each boot.
const BOOT_SESSION: &str = "kern.bootsessionuuid";

/// This boot's token, from the kernel's boot session UUID. A read that fails is not kept, so a
/// later call can still succeed.
pub(super) fn boot_id() -> io::Result<&'static str> {
    use sysctl::Sysctl;
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(id);
    }
    let raw = sysctl::Ctl::new(BOOT_SESSION)
        .and_then(|entry| entry.value_string())
        .map_err(|e| io::Error::other(format!("{BOOT_SESSION} could not be read: {e}")))?;
    let id = super::session_boot(&raw)
        .ok_or_else(|| io::Error::other(format!("{BOOT_SESSION} is no UUID: {raw:?}")))?;
    Ok(ID.get_or_init(|| id))
}

/// A kqueue with a `NOTE_EXIT` filter on the process, or nothing once it is gone.
pub(super) struct Waiter(Option<Kqueue>);

impl Waiter {
    pub(super) fn new(who: &Identity) -> io::Result<Self> {
        let pinned = Self::pin(who.pid)?;
        if pinned.0.is_none() {
            return Ok(pinned);
        }
        // The filter now watches whatever holds the ID, so check that it is the recorded process.
        match who.alive() {
            Alive::Yes => Ok(pinned),
            Alive::No => Ok(Self(None)),
            Alive::Unknown(why) => Err(io::Error::other(why)),
        }
    }

    /// A `NOTE_EXIT` filter on whatever process holds `pid` now. An exited process, a zombie
    /// included, refuses the filter, so it gives a waiter that answers at once.
    pub(super) fn pin(pid: u32) -> io::Result<Self> {
        let queue = Kqueue::new()?;
        let exit = KEvent::new(
            pid as usize,
            EventFilter::EVFILT_PROC,
            EvFlags::EV_ADD | EvFlags::EV_ONESHOT,
            FilterFlag::NOTE_EXIT,
            0,
            0,
        );
        match queue.kevent(&[exit], &mut [], Some(zero())) {
            Ok(_) => Ok(Self(Some(queue))),
            Err(nix::errno::Errno::ESRCH) => Ok(Self(None)),
            Err(e) => Err(e.into()),
        }
    }

    /// Waits for the exit, and with `stops` also for the request to end this process.
    pub(super) fn wait(&self, deadline: Instant, stops: bool) -> io::Result<Woke> {
        let Some(queue) = &self.0 else {
            return Ok(Woke::Exited);
        };
        let stop = stops.then(crate::stop::event).flatten();
        // Once, so a later wait that does not ask for the request does not wake on it for ever.
        let mut asked: Vec<_> = stop
            .map(|stop| {
                KEvent::new(
                    stop.as_raw_fd() as usize,
                    EventFilter::EVFILT_READ,
                    EvFlags::EV_ADD | EvFlags::EV_ONESHOT,
                    FilterFlag::empty(),
                    0,
                    0,
                )
            })
            .into_iter()
            .collect();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = nix::libc::timespec {
                tv_sec: left.as_secs() as nix::libc::time_t,
                tv_nsec: nix::libc::c_long::from(left.subsec_nanos() as i32),
            };
            let mut events = [KEvent::new(
                0,
                EventFilter::EVFILT_PROC,
                EvFlags::empty(),
                FilterFlag::empty(),
                0,
                0,
            ); 2];
            let came = match queue.kevent(&asked, &mut events, Some(timeout)) {
                Ok(0) if Instant::now() >= deadline => return Ok(Woke::Late),
                Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
                Ok(came) => &events[..came],
                Err(e) => return Err(e.into()),
            };
            asked.clear();
            let of = |event: &KEvent| event.filter() == Ok(EventFilter::EVFILT_PROC);
            if came.iter().any(of) {
                return Ok(Woke::Exited);
            }
            if stops {
                return Ok(Woke::Stop);
            }
        }
    }
}

fn zero() -> nix::libc::timespec {
    nix::libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    }
}
