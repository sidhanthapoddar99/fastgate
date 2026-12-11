//! Shared process admission, output monitoring and retirement.

pub mod capture;
pub mod drain;
pub mod guard;
pub mod native_case;
pub mod owned;
pub mod writes;
mod writes_usage;

use std::sync::Mutex;

/// How a process tree ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    Clean,
    Killed,
    Unknown,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
