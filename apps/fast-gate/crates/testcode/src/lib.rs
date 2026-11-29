//! Reads test code: finds each test by its language's own marks and measures it against the
//! project's limits, so a test does not grow long when it need not. It reports and suggests a
//! split; it never edits a test.
//!
//! Three rules: `test-length`, a test's lines of code with literal data apart; `test-file-length`,
//! a test file's or a Rust test module's lines of code; and `test-logic`, a test's cyclomatic and
//! cognitive complexity. Each warns by default; a project may set either length rule to fail,
//! while `test-logic`, a heuristic, warns at most.

pub mod allow;
pub mod check;
pub mod complexity;
pub mod constant;
pub mod find;
pub mod lang;
pub mod measure;
pub mod policy;
pub mod run;

pub use check::{Checked, Measured, check_file};
pub use lang::Lang;
pub use policy::{Enforce, Patch, Policy, Rule, Settings};
pub use run::{Ctx, check};
