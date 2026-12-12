//! The host signals the queue reads to decide when to start work: memory pressure and the load
//! average, as `doctor` names them. Each says how it is read, that the host has none, or why it
//! could not be read, so a missing signal is never shown as a quiet machine.

/// One host signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// The queue reads it from this source.
    Read { basis: &'static str },
    /// Read from this source only for the status view to show: no decision and no report uses
    /// it.
    Shown { basis: &'static str },
    /// This host keeps no such signal.
    Absent,
    /// The host keeps it, but it could not be read, and why.
    Unread(String),
}

/// The host signals of this machine now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSignals {
    pub pressure: Signal,
    pub load: Signal,
}

/// Reads this host's signals.
pub fn read() -> HostSignals {
    crate::machine::signals()
}
