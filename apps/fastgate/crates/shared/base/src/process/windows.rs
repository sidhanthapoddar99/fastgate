//! Windows bodies: a birth is the creation time `GetProcessTimes` gives, and an open process handle
//! wakes a wait. A handle opened while the birth matches pins that process, so its ID cannot name
//! another one while the handle is open.

use super::{Birth, BootToken, Identity};
use std::io;
use std::time::Instant;
use winsafe::{HPROCESS, HPROCESSLIST, co, guard::CloseHandleGuard};

fn win_error(error: co::ERROR) -> io::Error {
    io::Error::from_raw_os_error(error.raw() as i32)
}

/// The process with ID `pid`, opened to read its times and wait for it. `None` when there is no
/// such process, or it has exited and only a handle keeps its record.
fn open(pid: u32) -> io::Result<Option<(CloseHandleGuard<HPROCESS>, u64)>> {
    let access = co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE;
    let process = match HPROCESS::OpenProcess(access, false, pid) {
        Ok(process) => process,
        Err(co::ERROR::INVALID_PARAMETER) => return Ok(None),
        Err(e) => return Err(win_error(e)),
    };
    if process.WaitForSingleObject(Some(0)).map_err(win_error)? == co::WAIT::OBJECT_0 {
        return Ok(None);
    }
    let (creation, _, _, _) = process.GetProcessTimes().map_err(win_error)?;
    Ok(Some((process, u64::from(creation))))
}

pub(super) fn birth_of(pid: u32) -> io::Result<Option<Birth>> {
    Ok(open(pid)?.map(|(_, creation)| Birth::Windows { creation }))
}

/// The parent ID the process list records for this process. Windows never updates it when the
/// parent exits, so the caller checks the parent's birth.
pub(super) fn parent_pid() -> io::Result<Option<u32>> {
    let me = std::process::id();
    let mut list =
        HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None).map_err(win_error)?;
    for entry in list.iter_processes() {
        let entry = entry.map_err(win_error)?;
        if entry.th32ProcessID == me {
            return Ok(Some(entry.th32ParentProcessID).filter(|pid| *pid != 0));
        }
    }
    Ok(None)
}

pub(super) fn same_boot(_token: &BootToken) -> Option<bool> {
    None
}

/// The registry key whose `BootId` value the session manager raises once at each start.
const BOOT_KEY: &str =
    "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters";

/// This boot's token, from the session manager's boot counter. A read that fails is not kept, so
/// a later call can still succeed.
pub(super) fn boot_id() -> io::Result<&'static str> {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(id);
    }
    let value = winsafe::HKEY::LOCAL_MACHINE
        .RegGetValue(Some(BOOT_KEY), Some("BootId"), co::RRF::RT_REG_DWORD)
        .map_err(|e| {
            io::Error::other(format!(
                "the boot counter could not be read: {}",
                win_error(e)
            ))
        })?;
    let winsafe::RegistryValue::Dword(counter) = value else {
        return Err(io::Error::other("the boot counter is not a number"));
    };
    Ok(ID.get_or_init(|| super::counted_boot(counter)))
}

/// An open handle to the recorded process, or nothing once it is gone.
pub(super) struct Waiter(Option<CloseHandleGuard<HPROCESS>>);

impl Waiter {
    pub(super) fn new(who: &Identity) -> io::Result<Self> {
        let Birth::Windows { creation } = who.birth else {
            return Err(io::Error::other(format!(
                "process {} was not named by a Windows birth",
                who.pid
            )));
        };
        Ok(Self(
            open(who.pid)?
                .filter(|(_, born)| *born == creation)
                .map(|(process, _)| process),
        ))
    }

    pub(super) fn wait(&self, deadline: Instant) -> io::Result<bool> {
        let Some(process) = &self.0 else {
            return Ok(true);
        };
        let left = deadline.saturating_duration_since(Instant::now());
        // u32::MAX means INFINITE, so the longest finite wait is one less.
        let millis =
            u32::try_from(left.as_millis()).map_or(u32::MAX - 1, |ms| ms.min(u32::MAX - 1));
        match process
            .WaitForSingleObject(Some(millis))
            .map_err(win_error)?
        {
            co::WAIT::OBJECT_0 => Ok(true),
            co::WAIT::TIMEOUT => Ok(false),
            other => Err(io::Error::other(format!(
                "the wait for process ended with {}",
                other.raw()
            ))),
        }
    }
}
