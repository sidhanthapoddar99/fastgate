//! macOS bodies: a birth is `pbi_start_tvsec` and `pbi_start_tvusec` from libproc, and a kqueue
//! `NOTE_EXIT` filter wakes a wait.

use super::{Alive, Birth, BootToken, Identity};
use libproc::libproc::bsd_info::BSDInfo;
use libproc::libproc::proc_pid::pidinfo;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use rustix::process::Pid;
use std::io;
use std::time::Instant;

pub(super) fn birth_of(pid: u32) -> io::Result<Option<Birth>> {
    let Some(raw) = i32::try_from(pid).ok().filter(|pid| *pid > 0) else {
        return Ok(None);
    };
    match pidinfo::<BSDInfo>(raw, 0) {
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
        .and_then(|ctl| ctl.value_string())
        .map_err(|e| io::Error::other(format!("{BOOT_SESSION} could not be read: {e}")))?;
    let id = super::session_boot(&raw)
        .ok_or_else(|| io::Error::other(format!("{BOOT_SESSION} is no UUID: {raw:?}")))?;
    Ok(ID.get_or_init(|| id))
}

/// A kqueue with a `NOTE_EXIT` filter on the process, or nothing once it is gone.
pub(super) struct Waiter(Option<Kqueue>);

impl Waiter {
    pub(super) fn new(who: &Identity) -> io::Result<Self> {
        let queue = Kqueue::new()?;
        let exit = KEvent::new(
            who.pid as usize,
            EventFilter::EVFILT_PROC,
            EvFlags::EV_ADD | EvFlags::EV_ONESHOT,
            FilterFlag::NOTE_EXIT,
            0,
            0,
        );
        match queue.kevent(&[exit], &mut [], Some(zero())) {
            Ok(_) => {}
            Err(nix::errno::Errno::ESRCH) => return Ok(Self(None)),
            Err(e) => return Err(e.into()),
        }
        // The filter now watches whatever holds the ID, so check that it is the recorded process.
        match who.alive() {
            Alive::Yes => Ok(Self(Some(queue))),
            Alive::No => Ok(Self(None)),
            Alive::Unknown(why) => Err(io::Error::other(why)),
        }
    }

    pub(super) fn wait(&self, deadline: Instant) -> io::Result<bool> {
        let Some(queue) = &self.0 else {
            return Ok(true);
        };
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
            )];
            match queue.kevent(&[], &mut events, Some(timeout)) {
                Ok(0) if Instant::now() >= deadline => return Ok(false),
                Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
                Ok(_) => return Ok(true),
                Err(e) => return Err(e.into()),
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
