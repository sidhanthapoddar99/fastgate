//! The machine's live state: its threads, its memory, what is free now, its load and pressure,
//! and the cgroup limits above a process. Every process reads the same host numbers, so they all
//! plan alike; what binds one process alone, its affinity or a cgroup above it, bounds its own
//! runs. On Linux these come from `/proc` and the cgroup tree. Elsewhere they come from `sysinfo`;
//! what that platform does not expose is an error or absent, never a guess.

// RAM build placement needs tmpfs, the Linux open calls that keep a walk inside one mount, and a
// cgroup to charge a cache to; elsewhere the absent half, which never makes such a cache.
#[cfg_attr(not(target_os = "linux"), path = "builds/absent.rs")]
pub mod builds;
pub mod cgroup;
pub(crate) mod filesystem;
// The payload gate. On Linux it is an abstract socket the gated payload connects to, checked by
// its peer credentials; elsewhere the payload starts in the run's unit only once it is authorized.
#[cfg_attr(not(target_os = "linux"), path = "handoff/held.rs")]
pub(crate) mod handoff;
// A test build never looks up the account's home: it must name a private queue.
#[cfg(not(feature = "test-queue"))]
mod home;
pub(crate) mod interrupt;
pub mod procs;
// A run's RAM-backed temporary folders need tmpfs and the Linux open calls that keep a walk
// inside one mount; elsewhere none is made.
#[cfg_attr(not(target_os = "linux"), path = "temp/absent.rs")]
pub(crate) mod temp;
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
