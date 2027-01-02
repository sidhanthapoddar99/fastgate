//! Shared findings, unit verdicts and what they come to.

pub mod finding;
pub mod report;
pub mod result;

pub use finding::{Finding, Fix, Level, Place};
pub use result::{Status, UnitResult};
