//! The boot clock the queue's live timestamps use.

/// Milliseconds since boot, including suspend. Used only for live queue timestamps.
pub(crate) fn boot_ms() -> u64 {
    crate::machine::boot_ms()
}
