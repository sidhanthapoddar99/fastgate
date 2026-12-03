//! Reads test code: finds each test by its language's own marks and measures it against the
//! project's limits, so a test does not grow long when it need not. It reports and suggests a
//! split; it never edits a test.
//!
//! Three rules: `test-length`, a test's lines of code with literal data apart; `test-file-length`,
//! a test file's or a Rust test module's lines of code; and `test-logic`, a test's cyclomatic and
//! cognitive complexity. Two more find waits on the real clock: `test-sleep`, a fixed sleep, and
//! `test-real-clock`, an assertion that real time passed. Each warns by default; a project may
//! set either length rule to fail, while the heuristics, `test-logic` and the two wait rules,
//! warn at most. Four more find state that breaks parallel runs and many worktrees:
//! `test-fixed-port`, `test-shared-path`, `test-global-env` and `test-shared-database`, which
//! warn at most too.

pub mod allow;
pub mod check;
pub mod complexity;
pub mod constant;
pub mod find;
pub mod lang;
pub mod measure;
pub mod policy;
pub mod run;
pub mod shared;
pub mod wait;

pub use check::{Checked, Measured, check_file, shares_in_file, waits_in_file};
pub use lang::Lang;
pub use policy::{Enforce, Patch, Policy, Rule, Settings};
pub use run::{Ctx, check};
pub use shared::Share;
pub use wait::Wait;
