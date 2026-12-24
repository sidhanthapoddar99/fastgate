//! The machine status document: the queue's runs and waits with their reasons, the machine and
//! fastgate's share of it, the store's history and timings, per-project analytics, the config in
//! view, what fastgate can use here, and the remote hosts. `fastgate status --machine` prints it,
//! and every view draws it, so two views cannot disagree.
//!
//! Every reader only reads. The queue is read without its admission lock, so a run never waits on
//! a view.

pub mod builds;
pub mod chain;
pub mod doc;
mod gather;
pub mod outcome;
mod read;
mod stored;
pub mod wait;

pub use doc::*;
pub use gather::{Disk, Gatherer, Runs, Setup};
/// How many causes the document lists.
pub use read::commands::CAUSES;
pub use read::commands::ended as ended_run;
/// How many of the newest runs the history, and the per-project runs and times, count.
pub use read::history::RUNS as HISTORY_RUNS;
pub use read::machine::system;
