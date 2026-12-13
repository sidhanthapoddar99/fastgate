//! Shared process admission, output monitoring and retirement.

pub mod capture;
pub mod drain;
pub mod guard;
pub mod native_case;
pub mod owned;
pub mod writes;
mod writes_usage;

/// How a process tree ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    Clean,
    Killed,
    Unknown,
}
