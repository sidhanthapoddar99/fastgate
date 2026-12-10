//! The lease slices the queue makes through exec's `systemd` backend, and whether this user's
//! manager can make them.

pub(crate) use fastgate_exec::isolation::systemd::lease::{
    CapBaseline, FailedScope, HeldUnit, LauncherOom, MemoryHigh, Slice, SliceMemory,
    SliceOwnership, verify_memory_cap, weight,
};

/// Whether this user has a systemd user manager that can make scopes.
pub fn available() -> bool {
    fastgate_exec::isolation::systemd::cgroup::manager::available()
}

/// As [`available`], or why the manager's socket could not be checked.
pub fn state() -> Result<bool, String> {
    fastgate_exec::isolation::systemd::cgroup::manager::state()
}

/// Runs `work` with the next cgroup pin on this thread blocked in the shared reader pool, which
/// the queue's other stalls also use, so only one of them holds a worker at a time.
#[cfg(test)]
pub(crate) fn with_stalled_pin<T>(work: impl FnOnce() -> T) -> T {
    let _serial = crate::stalls::serial();
    fastgate_exec::isolation::systemd::lease::testing::with_stalled_pin(work)
}

#[cfg(test)]
mod tests;
