//! Lint, format and typecheck units: each runs a project's own tool at the version it pins, from
//! its folder, over the files the tool itself would check, and reads the tool's report into one
//! format.
//!
//! fastgate runs the tools side by side within a core budget and reports one shape of finding. A unit passes only on positive evidence that its tool
//! checked all of it; a tool that could not run, or whose report could not be read whole, leaves
//! its unit not run, never passed.

pub mod engine;
pub mod inputs;
pub mod parse;
mod process;
pub mod run;
pub mod tool;
pub mod unit;

pub use engine::{Job, run_all, run_jobs};
pub use fastgate_findings::{Finding, Fix, Level, Status, Summary, UnitResult};
pub use fastgate_findings::{finding, report, result, sarif};
pub use parse::{
    CargoArtifact, CargoBuildScript, CargoDebuginfo, CargoInventory, CargoProfile, CargoTarget,
};
pub use process::{Cost, Log, Record, Recording, UnitRecord};
pub use run::{Control, Ctx, ReportBudget, Scope};
pub use tool::{Mode, Tool};
pub use unit::Unit;
