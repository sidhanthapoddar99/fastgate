//! Lint, format and typecheck units: each runs a project's own tool at the version it pins, from
//! its folder, over its files, and reads the tool's report into one format.
//!
//! fast-gate never checks code itself. It chooses the files, answers unchanged ones from a cache
//! shared by every worktree, runs the tools side by side within a core budget, and reports one
//! shape of finding. A tool that could not run, or whose report could not be read, leaves its unit
//! not run, never passed.

pub mod cache;
pub mod engine;
pub mod files;
pub mod finding;
pub mod parse;
mod process;
pub mod report;
pub mod result;
pub mod run;
pub mod sarif;
pub mod tool;
pub mod unit;

pub use cache::Cache;
pub use engine::run_all;
pub use finding::{Finding, Fix, Level};
pub use report::Summary;
pub use result::{Status, UnitResult};
pub use run::Ctx;
pub use tool::{Mode, Scope, Tool};
pub use unit::Unit;
