//! Starts and supervises the process trees of fastgate's producers.

pub mod affinity;
pub mod capabilities;
pub mod disk;
pub mod isolation;
pub mod process;
pub mod producer;
#[cfg_attr(not(target_os = "linux"), path = "scratch_portable.rs")]
pub mod scratch;

#[cfg(test)]
mod nix_features;
