//! The machine's live state: its threads, its memory, what is free now, its load and pressure,
//! and the cgroup limits above a process. Admission counts CPU use on the cores a process can use.
//! The memory ledger and the machine shown in status still cover the host.
//! Linux reads `/proc` and the cgroup tree. Elsewhere `sysinfo` supplies the numbers, and
//! what that platform does not expose is an error or absent, never a guess.

pub(crate) mod affinity;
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
mod limit;
pub use limit::{By, Limit, limit, process_cores};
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

pub use filesystem::prove_local;
#[cfg(not(feature = "test-queue"))]
pub(crate) use home::account_home;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(not(target_os = "linux"))]
pub use other::*;

/// Only Linux can measure memory in a runner slice. A missing slice or
/// unreadable counters still leave the runner on ordinary charges.
pub const fn measures_runner_slice() -> bool {
    cfg!(target_os = "linux")
}

fn test_owner_from_env() -> Option<(u32, u64)> {
    std::env::var_os("FG_TEST_RUNTIME")?;
    let raw = std::env::var("FG_TEST_OWNER").ok()?;
    let (pid, birth) = raw.split_once(':')?;
    Some((pid.parse().ok()?, birth.parse().ok()?))
}
