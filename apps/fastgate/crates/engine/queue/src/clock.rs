//! The boot clock the queue's live timestamps use.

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
