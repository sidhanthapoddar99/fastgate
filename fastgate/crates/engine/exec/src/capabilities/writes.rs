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
