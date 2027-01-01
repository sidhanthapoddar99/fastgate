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

pub mod admit;
pub use machine::builds;
mod clock;
pub mod disk;
pub mod history;
pub mod launch;
pub mod lease;
mod lease_env;
pub mod machine;
#[cfg(all(test, target_os = "linux"))]
mod pool_tests;
mod probe;
mod records;
pub mod run_table;
pub mod scope;
pub mod signals;
mod sizing;
pub use sizing::{MIN_COLD_MEMORY, known_for, worth_waiting};
#[cfg(test)]
mod stalls;
pub mod steer;
pub mod store;
mod ticket;
pub mod tree;
pub mod view;

pub use admit::{NotEnded, Queue};
pub use disk::DiskProbes;
pub use launch::LAUNCHER;
pub use launch::{Ended, Finished, Launch, Started};
pub use lease::{CancelProbe, Lease};
pub use probe::{
    FIXED_QUEUE_CAPACITY_ENV, Probe, TEST_HOST_LIMITS_ENV, TEST_MACHINE_ENV, machine_memory,
};
pub use steer::{Cancelled, Reached};
pub use store::{CpuWindow, RunState, Store};
pub use tree::TreeState;
pub use view::Snapshot;
