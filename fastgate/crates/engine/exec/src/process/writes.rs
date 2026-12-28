//! Write charges: one usage record on every platform, and the Linux kernel's counters behind it.

pub use super::writes_usage::Usage;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Reading, Window, Worker, by_ended_children, cgroup_bytes, sampling_available};
#[cfg(target_os = "linux")]
pub(crate) use linux::{proc_bytes, reaping};
#[cfg(not(target_os = "linux"))]
mod uncounted;
#[cfg(not(target_os = "linux"))]
pub use uncounted::{Reading, Window, Worker, by_ended_children};
