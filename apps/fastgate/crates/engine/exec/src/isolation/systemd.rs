//! The `systemd` backend: units are transient systemd user slices, made over the user manager's
//! bus, held by the kernel's cgroup tree and shown empty by the kernel.

pub mod cgroup;
pub mod client;
pub mod scope;

/// The `systemd` backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Driver;
