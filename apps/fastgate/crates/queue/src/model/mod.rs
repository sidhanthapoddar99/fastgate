//! The queue's typed model: run IDs, the records on disk, and the limits the global config sets.

mod ids;
mod limits;
mod record;

pub use fastgate_config::Amount;
pub use ids::RunId;
pub use limits::{Budget, Limits, WaitingPolicy};
pub use record::{
    ALONE, Ask, Cap, Class, FORMAT, Grant, KNOWN_NEEDS, Kept, Lease, LockMode, POOL_PREFIX,
    Priority, Registration, Slot, TempLimits, Ticket, Who, connection_pool,
};
pub(crate) use record::{
    APPLICATION_GRANT, CHECKOUT_CAP, CHILD_ALLOCATION, COMPILER_CPU, EXPLICIT_SHARE, SHARE_PERCENT,
    SPECULATIVE_GRANT,
};

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch: the clock every record's times use, so processes agree.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Milliseconds since boot, including suspend. Used only for live queue timestamps.
pub(crate) fn boot_ms() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    (now.tv_sec as u64)
        .saturating_mul(1_000)
        .saturating_add((now.tv_nsec as u64) / 1_000_000)
}
