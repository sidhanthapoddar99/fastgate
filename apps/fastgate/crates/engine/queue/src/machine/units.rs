//! The parts of exec's Linux backends the queue's launcher and store still reach below the
//! isolation interface: the user manager's lease slices, the cgroup tree, process groups and the
//! signalling of a run's tree. On Linux they are exec's own modules. On every other platform the
//! same names hold an absent half: no lease slice can exist there, a probe of one reports that it
//! cannot be read, and a check that would need one fails, so nothing claims a unit or a limit the
//! host does not have.

#[cfg(target_os = "linux")]
pub(crate) use fastgate_exec::isolation::{group, signal, systemd};

/// A slice's cgroup folder held open, so the folder it names cannot be swapped for another.
#[cfg(target_os = "linux")]
pub(crate) type Pin = rustix::fd::OwnedFd;
#[cfg(not(target_os = "linux"))]
pub(crate) use fastgate_exec::isolation::ownership::CgroupPin as Pin;

#[cfg(not(target_os = "linux"))]
mod absent;
#[cfg(not(target_os = "linux"))]
pub(crate) use absent::{ABSENT, group, signal, systemd};
