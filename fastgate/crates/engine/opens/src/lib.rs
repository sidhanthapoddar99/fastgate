//! Which files a program and all that it starts open, look for and list, so that a test can be
//! skipped while each of them is as it was.
//!
//! Linux asks this process about each call that names a path, through a seccomp filter that needs
//! no rights. macOS and Windows have no recorder yet, and [`available`] says so, so every case runs
//! there. Whatever a recorder cannot follow makes the whole record unsure, because a file left out
//! of it would let a test be skipped that has to run.

#[cfg(test)]
mod lines;
mod opened;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "linux/mod.rs"]
mod recorder;
#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
#[path = "none.rs"]
mod recorder;
#[cfg(any(
    test,
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod rules;

pub use opened::{Opened, Scope, Seen};
pub use recorder::Recorder;

/// Why this system cannot record, if it cannot. A kernel or a container that refuses the recorder
/// shows only when [`Recorder::start`] fails.
pub fn available() -> Result<(), &'static str> {
    if cfg!(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) {
        Ok(())
    } else {
        Err("fastgate cannot record the files that a test opens on this system yet")
    }
}
