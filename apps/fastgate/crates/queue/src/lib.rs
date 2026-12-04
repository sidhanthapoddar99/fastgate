//! One queue for the whole machine: every fastgate run, from every project and worktree, takes a
//! lease on CPU threads and memory before it builds or tests, and waits its turn while the machine
//! is full, so the reserve the global config sets stays free for everything else.
//!
//! There is no daemon. Each waiting run holds a locked ticket. A running run holds a locked lease,
//! and its command runs in a systemd slice of its own: the lease lives while its lock is held or
//! its slice holds a process. A waiting run takes the admission lock, reads every live lease and
//! ticket, runs the pure [`schedule::plan`], and starts only when the plan grants its own ticket.
//! The kernel drops a lock when its last holder exits, and empties a slice when its last process
//! does, so a crash frees its share with no clean-up step.

pub mod admit;
mod bounded_io;
pub mod builds;
pub mod disk;
pub mod history;
pub mod jobs;
pub mod landing;
pub mod lanes;
pub mod launch;
pub mod lease;
pub mod machine;
pub mod model;
mod mountinfo;
pub mod pressure;
pub mod schedule;
pub mod scope;
pub mod steer;
pub mod store;
pub mod tree;
pub mod view;

pub use admit::{
    FIXED_QUEUE_CAPACITY_ENV, Foreground, JobAdmission, Probe, Queue, QueuedJob, Request, Wait,
};
pub use disk::DiskProbes;
pub use launch::{Ended, Finished, LAUNCHER, Launch, Started};
pub use lease::{
    LEASE_ENV, LEASE_ENV_NAMES, Lease, MEMORY_ENV, SLOTS_ENV, THREADS_ENV, TOOL_WIDTH_ENV_NAMES,
};
pub use model::{Ask, Cap, Class, Limits, POOL_PREFIX, Priority, RunId, Slot, connection_pool};
pub use steer::{Cancelled, Reached};
pub use store::{CpuWindow, Mark, PRIVATE_QUEUE_ENV, RunState, Store};
pub use tree::TreeState;
pub use view::Snapshot;

/// A byte count for people: the largest binary unit that keeps it at or above 1, with one decimal.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bytes_read_in_binary_units() {
        assert_eq!(super::bytes(512), "512 B");
        assert_eq!(super::bytes(3 << 29), "1.5 GiB");
        assert_eq!(super::bytes(16 << 30), "16.0 GiB");
    }
}
