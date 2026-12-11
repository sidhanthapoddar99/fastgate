//! The seam between the backend's rules and the calls that read a process. macOS reads libproc
//! through it; Linux reads `/proc`, so each rule runs on Linux with real processes; a test can
//! read a table.

use fastgate_base::process::Identity;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod procfs;

#[cfg(target_os = "macos")]
pub use macos::Libproc as Native;
#[cfg(target_os = "linux")]
pub use procfs::Procfs as Native;

/// One live process, as the tracker reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub identity: Identity,
    pub parent: u32,
    pub group: u32,
    pub session: u32,
}

/// What reading one process ID gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    Live(Proc),
    /// A zombie: the kernel shows it exited, so it runs nothing more.
    Exited,
    /// No process holds the ID.
    Gone,
    /// It could not be read, and nothing shows that it ended.
    Unread(String),
}

/// What a process that runs as the user can read about the user's processes.
pub trait ProcSource {
    /// The process with ID `pid` now.
    fn read(&self, pid: u32) -> Read;

    /// The IDs of the processes whose parent is `parent` now.
    fn children(&self, parent: u32) -> Result<Vec<u32>, String>;

    /// The IDs of the processes in process group `group` now.
    fn group(&self, group: u32) -> Result<Vec<u32>, String>;

    /// The IDs of every process the user runs now, for the full scan.
    fn all(&self) -> Result<Vec<u32>, String>;

    /// The memory a live process holds as its own, in bytes: its physical footprint on macOS.
    fn footprint(&self, pid: u32) -> Result<u64, String>;
}

/// The session this process runs in.
pub fn own_session() -> Result<u32, String> {
    let session = rustix::process::getsid(None).map_err(|e| format!("this session: {e}"))?;
    Ok(session.as_raw_nonzero().get().unsigned_abs())
}

#[cfg(test)]
pub mod table;
