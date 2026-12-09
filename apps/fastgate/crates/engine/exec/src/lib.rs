//! Starts and supervises the process trees of fastgate's producers.

pub mod capabilities;
pub mod cargo;
#[cfg(target_os = "linux")]
pub mod cgroup;
#[cfg(target_os = "linux")]
pub mod client;
pub mod deadline;
pub mod executable;
mod forbidden;
pub use forbidden::forbidden;
pub mod io_pool;
pub mod launch;
pub mod probe;
pub mod process;
#[cfg_attr(not(target_os = "linux"), path = "scratch_portable.rs")]
pub mod scratch;

#[cfg(any(target_os = "macos", windows))]
pub mod supervisor;
