//! The runner contract and the run itself: the hooks a language crate fills, the process tree
//! each target runs in, the reconciling of results with what was selected, and the budget each
//! case is judged on.
//!
//! [`session::run`] runs a list of targets. Each target goes through [`driver::drive`], which takes
//! any [`contract::Runner`] and gathers its evidence; [`verdict::decide`], the one place a verdict
//! is decided, turns that evidence into one status per case and per target.

pub mod case;
pub mod command;
pub mod contract;
pub mod database;
pub mod events;
mod folder;
pub mod judge;
pub mod language;
pub mod machine;
pub mod placement;
pub mod process;
pub mod recipes;
pub mod requested;
mod resource_command;
pub mod running;
pub mod session;
pub mod skips;
#[cfg(test)]
mod test_process;
pub mod verdict_cache;
pub mod width;

pub use case::junit;
pub use judge::{driver, verdict};

pub use case::{CaseId, CaseResult, Replay, Reported};
pub use verdict::{CaseStatus, TargetStatus, Why};
