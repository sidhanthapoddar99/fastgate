//! Whether a run's process tree has exited, for anything that reclaims what a run left, such as
//! the test database broker's copies.
//!
//! It asks the same question admission does: a run lives while its lease is locked or its slice
//! holds a process, so a program that closes its descriptors still counts, and the broker never
//! reclaims what a live run uses. An empty slice with verified ownership stays unknown
//! until the slice is removed.

use serde::Serialize;

/// What is known about a run's process tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TreeState {
    /// A process of the run still holds its lease, or its slice still holds a process.
    Running,
    /// Every process of the run has exited.
    Exited,
    /// Nothing is known: the queue holds no record of the run, which never took a lease here or
    /// ended more than a week ago, or something that tells could not be read. Nothing the run left
    /// may be reclaimed on this answer.
    Unknown,
}
