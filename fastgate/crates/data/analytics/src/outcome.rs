//! The words the store keeps for how a command, a target or a failure ended: a command's result,
//! a target's status and a failure's status. Whatever writes a row and whatever reads one back use
//! these, so a word renamed in one place cannot leave a reader counting nothing.

/// It ran, and every check passed.
pub const PASSED: &str = "passed";
/// It ran, and a check failed.
pub const FAILED: &str = "failed";
/// It could not run, or could not be judged.
pub const NOT_RUN: &str = "not_run";
/// A target whose runner found no test to run.
pub const NO_TESTS: &str = "no_tests";
/// It was stopped before it ended.
pub const INTERRUPTED: &str = "interrupted";
