//! Lint, format and typecheck units: each runs a project's own tool at the version it pins, from
//! its folder, over the files the tool itself would check, and reads the tool's report into one
//! format.
//!
//! fast-gate never checks code itself. It resolves what the tool reads, answers from a cache shared
//! by every worktree only what it can prove unchanged, runs the tools side by side within a core
//! budget, and reports one shape of finding. A unit passes only on positive evidence that its tool
//! checked all of it; a tool that could not run, or whose report could not be read whole, leaves
//! its unit not run, never passed.

pub mod engine;
pub mod inputs;
pub mod parse;
mod process;
pub mod run;
pub mod tool;
pub mod unit;

pub use engine::run_all;
pub use fast_gate_findings::{Cache, Finding, Fix, Level, Status, Summary, UnitResult};
pub use fast_gate_findings::{cache, finding, report, result, sarif};
pub use process::stop_all;
pub use run::Ctx;
pub use tool::{Mode, Tool};
pub use unit::Unit;
