//! Starts, observes and retires the process trees of fastgate's producers.

pub mod cargo;
pub mod cgroup;
pub mod client;
pub mod deadline;
pub mod io_pool;
pub mod process;
pub mod sandbox;
pub mod scratch;
pub mod stable_temp;

pub use process::scope::{ClosedLaunch, ClosedPrefix};
