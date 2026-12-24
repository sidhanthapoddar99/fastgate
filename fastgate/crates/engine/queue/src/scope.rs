//! The lease slices the queue makes through exec's `systemd` backend, and whether this user's
//! manager can make them.

pub(crate) use crate::machine::units::systemd::lease::{
    CapBaseline, FailedScope, HeldUnit, LauncherOom, MemoryHigh, Raising, Slice, SliceMemory,
    SliceOwnership, verify_memory_cap, weight,
};

pub(crate) use crate::machine::units::slice_for;

/// Whether this user has a systemd user manager that can make scopes.
pub fn available() -> bool {
    crate::machine::units::systemd::cgroup::manager::available()
}

/// As [`available`], or why the manager's socket could not be checked.
pub fn state() -> Result<bool, String> {
    crate::machine::units::systemd::cgroup::manager::state()
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
