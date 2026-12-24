//! Windows bodies: a birth is the creation time `GetProcessTimes` gives, and an open process handle
//! wakes a wait. A handle opened while the birth matches pins that process, so its ID cannot name
//! another one while the handle is open.

use super::{Ancestor, Birth, BootToken, Identity, Woke};
use std::io;
use std::time::{Duration, Instant};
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

/// One reading of the process list: each process's ID, its parent's and its program's file name.
pub(super) struct Processes(pub(super) Vec<(u32, u32, String)>);

impl Processes {
    pub(super) fn now() -> io::Result<Self> {
        let mut list = HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None)
            .map_err(win_error)?;
        let entries = list.iter_processes().map(|entry| {
            let entry = entry.map_err(win_error)?;
            Ok((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                entry.szExeFile(),
            ))
        });
        entries.collect::<io::Result<_>>().map(Self)
    }

    fn entry(&self, pid: u32) -> Option<&(u32, u32, String)> {
        self.0.iter().find(|entry| entry.0 == pid)
    }

    /// The parent of `child`. `None` when it is gone, also when its ID now names a later process,
    /// and for a process of another user, whose birth stays private.
    pub(super) fn above(&self, child: u32) -> io::Result<Option<Ancestor>> {
        let parent = self.entry(child).and_then(|entry| self.entry(entry.1));
        let Some((pid, _, file)) = parent.filter(|parent| parent.0 != 0) else {
            return Ok(None);
        };
        let birth = |pid| match birth_of(pid) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(None),
            read => read,
        };
        let (Some(born), Some(parent_born)) = (birth(child)?, birth(*pid)?) else {
            return Ok(None);
        };
        if born.before(&parent_born) != Some(false) {
            return Ok(None);
        }
        let file = file.to_ascii_lowercase();
        Ok(Some(Ancestor {
            pid: *pid,
            program: file.strip_suffix(".exe").unwrap_or(&file).into(),
        }))
    }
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

    /// A handle on whatever process holds `pid` now.
    pub(super) fn pin(pid: u32) -> io::Result<Self> {
        Ok(Self(open(pid)?.map(|(process, _)| process)))
    }

    /// Waits for the exit, and with `stops` also for the request to end this process, at which it
    /// looks every tenth of a second.
    pub(super) fn wait(&self, deadline: Instant, stops: bool) -> io::Result<Woke> {
        const LOOK: Duration = Duration::from_millis(100);
        while stops && !crate::stop::asked() && Instant::now() + LOOK < deadline {
            if self.exits_by(Instant::now() + LOOK)? {
                return Ok(Woke::Exited);
            }
        }
        let asked = stops && crate::stop::asked();
        let end = if asked { Instant::now() } else { deadline };
        Ok(match self.exits_by(end)? {
            true => Woke::Exited,
            false if asked => Woke::Stop,
            false => Woke::Late,
        })
    }

    fn exits_by(&self, deadline: Instant) -> io::Result<bool> {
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
