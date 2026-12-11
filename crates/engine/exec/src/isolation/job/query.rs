//! The seam between the Job backend's rules and the calls that read a Job. Windows reads the OS
//! through it; a test reads a table, so each rule is tested where no Job exists.

use fastgate_base::process::{Alive, Identity};

/// What opening a Job by its name gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// The Job was opened and holds this many processes.
    Active(u32),
    /// No Job of that name could be opened here, and why: its last handle closed, so its processes
    /// are being ended, or its name lives in another session.
    Unopenable(String),
}

/// What a process that has only a Job's name, and its launcher's identity, can read.
pub trait JobQuery {
    /// The session this process runs in. A Job's `Local\` name is found only from its own session.
    fn session(&self) -> Result<u32, String>;

    /// Whether the launcher that holds the Job's only handle still runs: its ID names a process
    /// born when it was, and that process has not exited.
    fn launcher(&self, who: &Identity) -> Alive;

    /// The Job named `name`, opened and closed inside this call, so the caller never keeps a dead
    /// launcher's tree alive. An error is a Job that was opened but could not be read.
    fn open(&self, name: &str) -> Result<Opened, String>;
}
