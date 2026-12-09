//! The queue's typed model: the records on disk, the limits the global config sets, and the
//! machine and filesystems a plan reads.

mod disk;
mod limits;
mod machine;
mod record;
mod sizing;

pub use disk::DiskPolicy;
pub use limits::{Budget, Limits, WaitingPolicy};
pub use machine::{CgroupMemory, Machine};
pub use record::{
    ALONE, APPLICATION_GRANT, Ask, CHECKOUT_CAP, CHILD_ALLOCATION, COMPILER_CPU, Cap, Class,
    EXPLICIT_SHARE, FORMAT, Grant, KNOWN_NEEDS, Kept, Lease, LockMode, POOL_PREFIX, Priority,
    Registration, SHARE_PERCENT, Slot, TempLimits, Ticket, Who, connection_pool,
};
