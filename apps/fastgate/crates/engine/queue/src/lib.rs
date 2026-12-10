//! One queue for the whole machine: every fastgate run, from every project and worktree, takes a
//! lease on CPU threads and memory before it builds or tests, and waits its turn while the machine
//! is full, so the reserve the global config sets stays free for everything else.
//!
//! There is no daemon. Each waiting run holds a locked ticket. A running run holds a locked lease,
//! and its command runs in a systemd slice of its own: the lease lives while its lock is held or
//! its slice holds a process. A waiting run takes the admission lock, reads every live lease and
//! ticket, runs the pure plan of `fastgate-schedule`, and starts only when the plan grants its own
//! ticket. The kernel drops a lock when its last holder exits, and empties a slice when its last
//! process does, so a crash frees its share with no clean-up step.

#[cfg(target_os = "linux")]
pub mod admit;
#[cfg(not(target_os = "linux"))]
mod portable;
#[cfg(not(target_os = "linux"))]
pub use portable::admit;
#[cfg(target_os = "linux")]
pub mod builds;
#[cfg(not(target_os = "linux"))]
pub use portable::builds;
#[cfg(target_os = "linux")]
pub mod disk;
#[cfg(not(target_os = "linux"))]
pub use portable::disk;
// Linux asks a coordinator to settle with a signal, so only other platforms read a mark.
#[cfg(any(test, not(target_os = "linux")))]
mod cancel_mark;
mod clock;
pub mod history;
#[cfg(target_os = "linux")]
pub mod launch;
mod lease_env;
mod probe;
mod records;
mod ticket;
#[cfg(not(target_os = "linux"))]
pub use portable::launch;
#[cfg(target_os = "linux")]
pub mod lease;
#[cfg(not(target_os = "linux"))]
pub use portable::lease;
#[cfg(target_os = "linux")]
pub mod machine;
#[cfg(not(target_os = "linux"))]
pub use portable::machine;
#[cfg(target_os = "linux")]
mod mountinfo;
#[cfg(all(test, target_os = "linux"))]
mod pool_tests;
#[cfg(target_os = "linux")]
pub mod scope;
pub mod signals;
mod sizing;
#[cfg(all(test, target_os = "linux"))]
mod stalls;
#[cfg(not(target_os = "linux"))]
pub use portable::scope;
#[cfg(target_os = "linux")]
pub mod steer;
#[cfg(not(target_os = "linux"))]
pub use portable::steer;
#[cfg(target_os = "linux")]
pub mod store;
#[cfg(not(target_os = "linux"))]
pub use portable::store;
pub mod tree;
pub mod view;

pub use admit::Queue;
pub use disk::DiskProbes;
#[cfg(target_os = "linux")]
pub use launch::LAUNCHER;
pub use launch::{Ended, Finished, Launch, Started};
pub use lease::Lease;
pub use probe::{FIXED_QUEUE_CAPACITY_ENV, Probe};
pub use steer::{Cancelled, Reached};
pub use store::{CpuWindow, RunState, Store};
pub use tree::TreeState;
pub use view::Snapshot;
