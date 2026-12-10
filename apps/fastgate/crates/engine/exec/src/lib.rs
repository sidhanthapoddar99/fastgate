//! Starts and supervises the process trees of fastgate's producers.

pub mod affinity;
pub mod capabilities;
#[cfg(any(target_os = "macos", test))]
mod census;
#[cfg(target_os = "linux")]
pub mod cgroup;
#[cfg(target_os = "linux")]
pub mod client;
pub mod deadline;
pub mod io_pool;
pub mod process;
#[cfg_attr(not(target_os = "linux"), path = "scratch_portable.rs")]
pub mod scratch;

#[cfg(any(target_os = "macos", windows))]
pub mod supervisor;

#[cfg(test)]
mod nix_features;
