//! The machine's live state: its threads, its memory, what is free now, its load and pressure,
//! and the cgroup limits above a process. Every process reads the same host numbers, so they all
//! plan alike; what binds one process alone, its affinity or a cgroup above it, bounds its own
//! runs. On Linux these come from `/proc` and the cgroup tree. Elsewhere they come from `sysinfo`;
//! what that platform does not expose is an error or absent, never a guess.

pub mod cgroup;
mod filesystem;
// A test build never looks up the account's home: it must name a private queue.
#[cfg(not(feature = "test-queue"))]
mod home;
pub(crate) mod interrupt;
pub mod procs;
pub(crate) mod units;
pub(crate) mod witness;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod other;

pub(crate) use filesystem::prove_local;
#[cfg(not(feature = "test-queue"))]
pub(crate) use home::account_home;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(not(target_os = "linux"))]
pub use other::*;
