//! How this host counts a run's writes, and the system change that would count them exactly where
//! the host's manager can make it. Reports read this; only the systemd backend knows the change.

use serde::Serialize;
use std::io;
use std::path::PathBuf;

/// A system manager drop-in that would turn exact write accounting on, with how it takes effect.
/// `fastgate doctor --json` prints these fields, so their names are public keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropIn {
    pub path: String,
    pub content: String,
    pub reload: &'static str,
    pub takes_effect: &'static str,
}

/// How writes are counted here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accounting {
    /// The run's unit counts them exactly.
    Exact,
    /// Each process's own count is used, for `reason`; `fix` would make them exact.
    Fallback { reason: String, fix: Option<DropIn> },
    /// This host counts no writes for a unit, and nothing here can change that.
    Unavailable(&'static str),
}

/// Why no write accounting can be fixed on a host whose backend has no manager to change.
#[cfg(not(target_os = "linux"))]
const NO_MANAGER: &str = "systemd I/O accounting is unavailable on this platform";

/// How this host counts a run's writes, read now.
pub fn accounting() -> Accounting {
    #[cfg(target_os = "linux")]
    return crate::isolation::systemd::scope::io_accounting::accounting();
    #[cfg(not(target_os = "linux"))]
    Accounting::Unavailable(NO_MANAGER)
}

/// Whether a person has put the drop-in in place, for a host that does not count exactly yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    No,
    /// The user manager runs since before it, so it works from the manager's next start on.
    Waits,
    /// The manager started after it and still does not share the counter, so putting it in place
    /// again changes nothing.
    Stands,
}

/// What starts the user manager again, in words for a person.
pub const NEXT_START: &str = "restart the computer, or log out of every session and in again";

/// What a person loses while the host does not count a run's writes for it.
pub const WITHOUT: &str = "Without cgroup I/O accounting, fastgate counts writes by children it \
                           waits for. A total it cannot attribute is shown as `not recorded`.";

/// Whether the drop-in is in place here. It reads two files' times and starts no program.
pub fn placed() -> Placed {
    #[cfg(target_os = "linux")]
    return crate::isolation::systemd::scope::io_accounting::placed();
    #[cfg(not(target_os = "linux"))]
    Placed::No
}

/// Where this user's drop-in is when a person installed it, or `None` where no manager takes one.
pub fn installed_drop_in() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return Some(crate::isolation::systemd::scope::io_accounting::own_path());
    #[cfg(not(target_os = "linux"))]
    None
}

/// Installs `fix` with the system manager and reloads it, after the caller's yes.
pub fn install(fix: &DropIn) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return crate::isolation::systemd::scope::io_accounting::install_drop_in(fix);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fix;
        Err(io::Error::new(io::ErrorKind::Unsupported, NO_MANAGER))
    }
}
