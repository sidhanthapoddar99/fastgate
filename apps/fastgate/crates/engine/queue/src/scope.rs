//! The lease slices the queue makes through exec's `systemd` backend, and whether this user's
//! manager can make them.

pub(crate) use crate::machine::units::systemd::lease::{
    CapBaseline, FailedScope, HeldUnit, LauncherOom, MemoryHigh, Slice, SliceMemory,
    SliceOwnership, verify_memory_cap, weight,
};

/// A new lease slice for `run`, below the cgroup `own` the caller runs in, so the caller's limits
/// bind the run, with its unit names checked against the run.
#[cfg(target_os = "linux")]
pub(crate) fn slice_for(
    run: &fastgate_base::RunId,
    own: &std::path::Path,
) -> Result<Slice, String> {
    let slice = Slice::for_run_at(run, Some(own));
    slice.validate(run)?;
    Ok(slice)
}

/// No lease slice can be made on a platform with no systemd user manager.
#[cfg(not(target_os = "linux"))]
pub(crate) fn slice_for(
    run: &fastgate_base::RunId,
    own: &std::path::Path,
) -> Result<Slice, String> {
    let _ = (run, own);
    Err(crate::machine::units::ABSENT.to_owned())
}

/// Whether this user has a systemd user manager that can make scopes.
pub fn available() -> bool {
    crate::machine::units::systemd::cgroup::manager::available()
}

/// As [`available`], or why the manager's socket could not be checked.
pub fn state() -> Result<bool, String> {
    crate::machine::units::systemd::cgroup::manager::state()
}

/// Runs `work` with the next cgroup pin on this thread blocked in the shared reader pool, which
/// the queue's other stalls also use, so only one of them holds a worker at a time.
#[cfg(test)]
pub(crate) fn with_stalled_pin<T>(work: impl FnOnce() -> T) -> T {
    let _serial = crate::stalls::serial();
    crate::machine::units::systemd::lease::testing::with_stalled_pin(work)
}

#[cfg(test)]
mod tests;
