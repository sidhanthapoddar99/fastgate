//! Shared findings, unit verdicts, totals and text reports.

pub mod finding;
pub mod report;
pub mod result;

pub use finding::{Finding, Fix, Level, Place};
pub use report::Summary;
pub use result::{Status, UnitResult};
