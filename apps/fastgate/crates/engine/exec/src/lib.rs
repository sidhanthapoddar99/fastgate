//! Starts and supervises the process trees of fastgate's producers.

pub mod affinity;
pub mod capabilities;
pub mod isolation;
pub mod link;
pub mod process;
#[cfg_attr(not(target_os = "linux"), path = "scratch_portable.rs")]
pub mod scratch;

#[cfg(any(target_os = "macos", windows))]
pub mod supervisor;

#[cfg(test)]
mod nix_features;
