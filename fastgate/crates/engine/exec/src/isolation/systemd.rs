//! The `systemd` backend: units are transient systemd user slices, made over the user manager's
//! bus, held by the kernel's cgroup tree and shown empty by the kernel.

pub mod bus;
pub mod cache_save;
pub mod cgroup;
pub mod client;
pub mod lease;
pub mod members;
pub mod membership;
pub mod memory_sample;
pub mod retire;
pub mod scope;
pub(crate) mod scope_kills;
pub mod sweep;

/// The `systemd` backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Driver;
