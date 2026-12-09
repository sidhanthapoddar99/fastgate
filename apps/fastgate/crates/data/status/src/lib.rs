//! The machine status document: the queue's runs and waits with their reasons, the machine and
//! fastgate's share of it, the store's history and timings, per-project analytics, the config in
//! view, what fastgate can use here, and the remote hosts. `fastgate status --machine` prints it,
//! and every view draws it, so two views cannot disagree.
//!
//! Every reader only reads. The queue is read without its admission lock, so a run never waits on
//! a view.

pub mod builds;
pub mod doc;
mod gather;
pub mod insights;
mod read;
mod stored;
pub mod wait;

pub use doc::*;
pub use fastgate_queue::bytes;
pub use gather::{Disk, Gatherer, Setup};
/// How many of the newest runs the history, and the per-project runs and times, count.
pub use read::history::RUNS as HISTORY_RUNS;

/// Milliseconds since the Unix epoch, as `fastgate_base::time::now_ms` gives them, for the views
/// that do not depend on base.
pub fn now_ms() -> u64 {
    fastgate_base::time::now_ms()
}
