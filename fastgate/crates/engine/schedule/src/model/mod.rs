//! The queue's typed model: the records on disk, the limits the global config sets, and the
//! machine and filesystems a plan reads.

mod disk;
mod limits;
mod machine;
mod pace;
mod record;
mod sizing;

pub use disk::DiskPolicy;
pub use limits::{Budget, Limits, WaitingPolicy, reserved_threads};
pub use machine::{CgroupMemory, Machine, PRESSURE_STOP, stalls};
pub use pace::Pace;
pub use record::{
    ALONE, APPLICATION_GRANT, Ask, Builds, CHECKOUT_CAP, CHILD_ALLOCATION, Cap, Class,
    EXPLICIT_SHARE, FORMAT, Grant, Growth, KNOWN_NEEDS, Kept, Lease, LockMode, POOL_PREFIX,
    Priority, Registration, SERVICE_RELEASE, SHARE_PERCENT, Slot, TempLimits, Ticket, Who,
    connection_pool,
};
pub(crate) use sizing::most_of;
