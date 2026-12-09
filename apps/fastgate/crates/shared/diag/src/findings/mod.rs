//! Shared findings, unit verdicts, totals, text and SARIF reports, and the checker thread pool.

pub mod finding;
pub mod input;
pub mod pool;
pub mod report;
pub mod result;
pub mod sarif;

pub use finding::{Finding, Fix, Level, Place};
pub use report::Summary;
pub use result::{Status, UnitResult};
