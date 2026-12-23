//! fastgate's recorded history: the SQLite store in the home, the case and target timings it
//! holds, what `fastgate home` reports about it, and the per-project insights drawn from it.

pub mod commands;
pub mod home_status;
pub mod insights;
pub mod local_time;
pub mod outcome;
pub mod projects;
pub mod store;
pub mod timings;

pub use store::{Dumped, Reader, STORE_GENERATION, Schema, Snapshot, Store};
