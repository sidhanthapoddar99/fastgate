//! The queue's typed model: run IDs, the records on disk, and the limits the global config sets.

mod ids;
mod limits;
mod record;

pub use fast_gate_config::Amount;
pub use ids::RunId;
pub use limits::{Budget, Limits, WaitingPolicy};
pub use record::{
    ALONE, Ask, Cap, Class, FORMAT, Grant, KNOWN_NEEDS, Kept, Lease, LockMode, POOL_PREFIX,
    Priority, Registration, Slot, Ticket, Who, connection_pool,
};

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch: the clock every record's times use, so processes agree.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
