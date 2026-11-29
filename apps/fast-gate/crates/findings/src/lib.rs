//! The one result format every check reports in, whatever ran it: an outside tool's lint, format
//! or type check, or fast-gate's own test-code rules. A finding, a unit's result with the one rule
//! that decides its status, the totals and text report, SARIF, and the thread pool both kinds of check run on.

pub mod finding;
pub mod input;
pub mod pool;
pub mod report;
pub mod result;
pub mod sarif;

pub use finding::{Finding, Fix, Level, Place};
pub use report::Summary;
pub use result::{Status, UnitResult};
