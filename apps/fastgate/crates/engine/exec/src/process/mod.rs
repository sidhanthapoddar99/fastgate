//! Shared process admission, output monitoring and retirement.

#[cfg_attr(not(target_os = "linux"), path = "portable/capture.rs")]
pub mod capture;
#[cfg(target_os = "linux")]
pub mod drain;
pub mod guard;
#[cfg(target_os = "linux")]
pub mod manager;
pub mod native_case;
#[cfg_attr(not(target_os = "linux"), path = "portable/owned.rs")]
pub mod owned;
#[cfg(target_os = "linux")]
pub mod reaper;
#[cfg(target_os = "linux")]
pub mod retire;
#[cfg(target_os = "linux")]
pub mod scope;
#[cfg(target_os = "linux")]
pub mod tree;
#[cfg_attr(not(target_os = "linux"), path = "portable/writes.rs")]
pub mod writes;
mod writes_usage;

#[cfg(target_os = "linux")]
use std::sync::Mutex;

/// How a process tree ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    Clean,
    Killed,
    Unknown,
}

#[cfg(target_os = "linux")]
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
