//! The queue's typed model: the records on disk, and the limits the global config sets.

mod limits;
mod record;

pub use limits::{Budget, Limits, WaitingPolicy};
pub use record::{
    ALONE, Ask, Cap, Class, FORMAT, Grant, KNOWN_NEEDS, Kept, Lease, LockMode, POOL_PREFIX,
    Priority, Registration, Slot, TempLimits, Ticket, Who, connection_pool,
};
#[cfg(target_os = "linux")]
pub(crate) use record::{
    APPLICATION_GRANT, CHECKOUT_CAP, CHILD_ALLOCATION, COMPILER_CPU, EXPLICIT_SHARE, SHARE_PERCENT,
};

/// Milliseconds since boot, including suspend. Used only for live queue timestamps.
#[cfg(target_os = "linux")]
pub(crate) fn boot_ms() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    (now.tv_sec as u64)
        .saturating_mul(1_000)
        .saturating_add((now.tv_nsec as u64) / 1_000_000)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn boot_ms() -> u64 {
    sysinfo::System::uptime().unwrap_or(0).saturating_mul(1000)
}
