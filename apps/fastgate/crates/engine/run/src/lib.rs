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
#[cfg_attr(windows, path = "folder/windows.rs")]
pub mod folder;
pub mod judge;
pub mod language;
pub mod machine;
pub mod placement;
#[cfg_attr(not(target_os = "linux"), path = "process/portable.rs")]
pub mod process;
pub mod session;
pub mod verdict_cache;
pub mod width;

pub use case::junit;
pub use judge::{driver, verdict};
pub use process::guard;

pub use case::{CaseId, CaseResult, Reported};
pub use verdict::{CaseStatus, TargetStatus, Why};
