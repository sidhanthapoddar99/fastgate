//! Starts and supervises the process trees of fastgate's producers.

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
compile_error!("fastgate runs on Linux, macOS and Windows");

pub mod affinity;
pub mod capabilities;
pub mod disk;
pub mod isolation;
#[cfg(any(test, feature = "test-scratch"))]
pub mod outside;
pub mod process;
pub mod producer;
#[cfg(all(test, target_os = "linux"))]
mod rerun;
#[cfg_attr(not(target_os = "linux"), path = "scratch_portable.rs")]
pub mod scratch;
#[cfg(all(test, target_os = "linux"))]
#[expect(
    unreachable_pub,
    dead_code,
    reason = "Linux tests exercise the portable scratch lock directly"
)]
mod scratch_portable;
#[cfg(any(test, feature = "test-scratch"))]
pub mod snapshot;

#[cfg(test)]
mod nix_features;
