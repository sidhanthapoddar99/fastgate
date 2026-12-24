//! A process named so that pid reuse cannot fool a check: its ID plus its birth, which the kernel
//! fixes when the process starts. Also the boot a record was written on, and a wait that wakes when
//! a named process exits.
//!
//! Linux names a birth by start ticks since boot, so a birth is only comparable within one boot,
//! and the boot ID says which one. macOS and Windows name a birth by an absolute start time. Their
//! boot times follow wall-clock steps, so off Linux [`same_boot`] answers "cannot tell" and never
//! "a different boot": a false "different boot" would free a live process's room.

use std::io;
use std::time::Instant;

pub mod ending;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// One Toolhelp snapshot of process IDs, recorded parent IDs and image names.
/// The IDs alone do not prove ancestry. A caller must also check process lifetimes.
#[cfg(windows)]
pub fn windows_processes() -> io::Result<Vec<(u32, u32, String)>> {
    Ok(windows::Processes::now()?.0)
}

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
use macos as os;
#[cfg(windows)]
use windows as os;

/// A process: its ID and its birth.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    pub pid: u32,
    pub birth: Birth,
}

/// When a process started, as its platform names it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Birth {
    /// Field 22 of `/proc/<pid>/stat`, in clock ticks since the boot named beside it.
    LinuxTicks { ticks: u64, boot: BootToken },
    /// `pbi_start_tvsec` and `pbi_start_tvusec`, fixed at fork.
    Darwin { start_sec: u64, start_usec: u64 },
    /// The creation time `GetProcessTimes` gives, in 100 ns units since 1601.
    Windows { creation: u64 },
}

impl Birth {
    /// The birth as one number, which orders births of one boot and changes when the ID passes to
    /// another process. Records that name a process by its ID and this number keep it.
    pub fn number(&self) -> u64 {
        match self {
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

    /// Whether this birth is strictly earlier than `other`. `None` when the two cannot be ordered:
    /// they come from different platforms or, on Linux, from different boots.
    pub fn before(&self, other: &Birth) -> Option<bool> {
        match (self, other) {
            (Birth::LinuxTicks { ticks: a, boot: x }, Birth::LinuxTicks { ticks: b, boot: y }) => {
                (x == y).then_some(a < b)
            }
            (
                Birth::Darwin {
                    start_sec: a,
                    start_usec: c,
                },
                Birth::Darwin {
                    start_sec: b,
                    start_usec: d,
                },
            ) => Some((a, c) < (b, d)),
            (Birth::Windows { creation: a }, Birth::Windows { creation: b }) => Some(a < b),
            _ => None,
        }
    }
}

/// The boot a Linux birth belongs to: the kernel's boot ID as it was read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct BootToken(String);

impl BootToken {
    /// A boot ID as a record holds it.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether a process named by an [`Identity`] still runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alive {
    Yes,
    No,
    /// It could not be told, and why.
    Unknown(String),
}

impl Identity {
    /// This process.
    pub fn this() -> io::Result<Identity> {
        let pid = std::process::id();
        Self::of(pid)?.ok_or_else(|| io::Error::other(format!("process {pid} cannot read itself")))
    }

    /// The process with ID `pid` now. `None` when there is no such process.
    pub fn of(pid: u32) -> io::Result<Option<Identity>> {
        Ok(os::birth_of(pid)?.map(|birth| Identity { pid, birth }))
    }

    /// The ID of this process's parent now: whoever adopted it once the starter is gone. `None`
    /// when the platform names no parent.
    pub fn parent_pid() -> io::Result<Option<u32>> {
        os::parent_pid()
    }

    /// This process's parent: the process that started it, recorded at the first call, while it
    /// still runs. `None` once that parent is gone, even after a reaper adopted this process,
    /// because the reaper was born earlier too and would pass a birth check. Ask once at start,
    /// while the parent surely lives: a first call after it died would record the reaper.
    pub fn parent() -> io::Result<Option<Identity>> {
        static RECORDED: std::sync::OnceLock<Option<Identity>> = std::sync::OnceLock::new();
        let recorded = match RECORDED.get() {
            Some(recorded) => recorded,
            None => {
                let now = Self::started_by()?;
                RECORDED.get_or_init(|| now)
            }
        };
        let Some(parent) = recorded else {
            return Ok(None);
        };
        if os::parent_pid()? != Some(parent.pid) {
            return Ok(None);
        }
        match parent.alive() {
            Alive::Yes => Ok(Some(parent.clone())),
            Alive::No => Ok(None),
            Alive::Unknown(why) => Err(io::Error::other(why)),
        }
    }

    /// The process the platform names as this one's parent now, unless it was born after this
    /// one, which a parent cannot be. Linux counts births in clock ticks, so a parent that started
    /// this process at once can share its tick.
    fn started_by() -> io::Result<Option<Identity>> {
        let me = Self::this()?;
        let Some(pid) = os::parent_pid()? else {
            return Ok(None);
        };
        let Some(parent) = Self::of(pid)? else {
            return Ok(None);
        };
        match me.birth.before(&parent.birth) {
            Some(false) => Ok(Some(parent)),
            Some(true) => Ok(None),
            None => Err(io::Error::other(format!(
                "the birth of parent {pid} cannot be ordered against this process's"
            ))),
        }
    }

    /// Whether this process still runs: its ID names a process with the same birth.
    pub fn alive(&self) -> Alive {
        if let Birth::LinuxTicks { boot, .. } = &self.birth {
            match same_boot(boot) {
                Some(true) => {}
                Some(false) => return Alive::No,
                None => return Alive::Unknown("this boot cannot be told".into()),
            }
        }
        match Self::of(self.pid) {
            Ok(Some(now)) if now.birth == self.birth => Alive::Yes,
            Ok(_) => Alive::No,
            Err(e) => Alive::Unknown(format!("process {} cannot be read: {e}", self.pid)),
        }
    }
}

/// A process above this one, and the short name of its program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ancestor {
    pub pid: u32,
    pub program: String,
}

/// More processes than any real chain has, so a damaged process list cannot hold the walk.
const DEEPEST: usize = 64;

/// The processes above this one, nearest first, and whether nothing on the way stayed unread. The
/// walk ends at the first process of another user whose parent the platform keeps private.
pub fn ancestors() -> (Vec<Ancestor>, bool) {
    let mut above = Vec::new();
    let Ok(list) = os::Processes::now() else {
        return (above, false);
    };
    let mut child = std::process::id();
    while above.len() < DEEPEST {
        match list.above(child) {
            Ok(Some(next)) => {
                child = next.pid;
                above.push(next);
            }
            Ok(None) => return (above, true),
            Err(_) => return (above, false),
        }
    }
    (above, false)
}

/// The short name of the program at `path`. An installer that keeps each version as
/// `<program>/versions/<version>` names the file by its version, so the folder says which it is.
#[cfg(any(target_os = "macos", test))]
fn program_name(path: &std::path::Path) -> Option<String> {
    let named = |path: &std::path::Path| Some(path.file_name()?.to_string_lossy().into_owned());
    match path.parent() {
        Some(versions) if versions.ends_with("versions") => named(versions.parent()?),
        _ => named(path),
    }
}

/// Whether `token` names this boot. Linux: `Some` of the comparison, or `None` when the boot ID
/// cannot be read. Elsewhere always `None`, because boot times follow wall-clock steps.
pub fn same_boot(token: &BootToken) -> Option<bool> {
    os::same_boot(token)
}

/// A token that names this boot and no other, which any process can compute, so a record written
/// on one boot never reads as written on another. Linux: the kernel's boot ID. macOS: the
/// `kern.bootsessionuuid` the kernel makes at each boot. Windows: the boot counter the session
/// manager raises at each start. A token that cannot be read is an error,
/// never a value made from the clock, because boot times follow wall-clock steps.
pub fn boot_id() -> io::Result<&'static str> {
    os::boot_id()
}

/// The boot token for the value of a counter the system raises once per boot.
pub fn counted_boot(counter: u32) -> String {
    format!("boot-{counter}")
}

/// The boot token for a boot session UUID as the system gave it, `None` when the value is not a
/// UUID. Case is dropped, so one boot has one token however the value was spelled. An empty or
/// malformed value names no boot, and nothing is made up in its place, because a wrong token would
/// match records from another boot.
pub fn session_boot(raw: &str) -> Option<String> {
    let id = raw.trim().to_ascii_lowercase();
    (is_uuid(&id) && id.bytes().any(|b| b != b'0' && b != b'-')).then_some(id)
}

/// Whether `id` has a UUID's shape: 36 characters, lowercase or uppercase hex digits, with dashes
/// at 8, 13, 18 and 23.
pub fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// Wakes when one process exits: a pidfd on Linux, a kqueue `NOTE_EXIT` on macOS, and a process
/// handle on Windows. It pins the process it names, so a reused ID never answers for it.
pub struct ExitWaiter(os::Waiter);

impl ExitWaiter {
    /// A waiter for `who`. A process that has already exited, or whose ID now names another
    /// process, gives a waiter that answers at once.
    pub fn new(who: &Identity) -> io::Result<ExitWaiter> {
        os::Waiter::new(who).map(ExitWaiter)
    }

    /// A waiter for `child`, which must not have been waited for yet: until then its ID cannot
    /// pass to another process, so no birth needs checking, and a child that already exited gives
    /// a waiter that answers at once.
    pub fn child(child: &std::process::Child) -> io::Result<ExitWaiter> {
        os::Waiter::pin(child.id()).map(ExitWaiter)
    }

    /// Waits until the process exits or `deadline` passes, and says whether it exited.
    pub fn wait(&self, deadline: Instant) -> io::Result<bool> {
        Ok(self.0.wait(deadline, false)? == Woke::Exited)
    }

    /// As [`wait`](Self::wait), for a process that only answers a question: the wait also ends once
    /// somebody asks this process to end ([`crate::stop`]).
    pub fn wait_or_stop(&self, deadline: Instant) -> io::Result<Woke> {
        self.0.wait(deadline, true)
    }
}

/// What ended a wait. An exit counts first when several came together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woke {
    Exited,
    /// Somebody asked this process to end.
    Stop,
    /// The deadline passed.
    Late,
}

#[cfg(test)]
mod tests;
