//! The queue's one source tree, built as its own crate on the platforms where the library still
//! names the portable store. The library's root names `store`, `admit`, `launch`, `lease` and
//! `steer` off Linux map to the portable queue, so the same file paths cannot also be compiled
//! there under those names. This root compiles them under their real names, so a cross check sees
//! every line that will replace the portable queue. On Linux it is empty, because the library
//! already builds these files. Every check off Linux builds it, so no change can break a platform
//! without that check failing.
#![cfg(not(target_os = "linux"))]
pub mod admit;
// RAM build placement needs tmpfs, the Linux open calls that keep a walk inside one mount, and a
// cgroup to charge a cache to; this platform has none, so its builds module is the absent half.
#[path = "builds/absent.rs"]
pub mod builds;
mod clock;
pub mod disk;
pub mod history;
pub mod launch;
pub mod lease;
mod lease_env;
pub mod machine;
mod mountinfo;
mod probe;
mod records;
pub mod scope;
pub mod signals;
pub mod steer;
pub mod store;
mod ticket;
pub mod tree;
pub use admit::Queue;
pub use disk::DiskProbes;
pub use launch::{Ended, Finished, Launch, Started};
pub use lease::Lease;
pub use probe::{FIXED_QUEUE_CAPACITY_ENV, Probe};
pub use steer::{Cancelled, Reached};
pub use store::{CpuWindow, RunState, Store};
pub use tree::TreeState;
