//! The physical disks behind a folder: how much each took since boot, and how worn each says it is.
//!
//! The kernel counts what reaches a disk for everyone to read. Wear is in the disk's own health
//! log, which only a system service may read, so it is asked of that service and never of the disk.

#[cfg_attr(not(target_os = "linux"), path = "disk/other.rs")]
#[cfg_attr(target_os = "linux", path = "disk/linux.rs")]
mod host;
mod wear;

pub use wear::{Unread, Wear, wear};

use std::path::Path;

/// A physical disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    /// The maker's own ID, so a disk keeps it when the kernel names the disks in another order.
    /// The kernel's name for a disk that gives none.
    pub id: String,
    /// The kernel's name, such as `nvme0n1`.
    pub name: String,
    pub model: Option<String>,
    /// Bytes written by everything since the disk was attached, at boot for most.
    pub written: u64,
}

/// This boot of the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    pub id: String,
    pub at_ms: u64,
}

/// The room on the filesystem that holds a folder, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// What this user may still write.
    pub free: u64,
    pub total: u64,
}

/// The room where `folder` is, or why it is unknown.
pub fn space(folder: &Path) -> Result<Space, String> {
    host::space(folder)
}

/// The physical disks that hold `folder`, each once, or why none can be named. A volume over
/// several disks gives them all, and an encrypted or logical volume gives the disks below it.
pub fn behind(folder: &Path) -> Result<Vec<Disk>, String> {
    host::behind(folder)
}

/// This boot, or why it is unknown.
pub fn boot() -> Result<Boot, String> {
    host::boot()
}
