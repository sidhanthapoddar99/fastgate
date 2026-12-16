//! The words a command's `result`, a target's `status` and a failure's `status` carry in the
//! document. The document copies them from the store, so each is the store's own word, as a test
//! checks; a view compares against these, never a word of its own.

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

#[cfg(test)]
mod tests {
    use fastgate_analytics::outcome as kept;

    #[test]
    fn each_word_is_the_stores_word() {
        let ours = [
            super::PASSED,
            super::FAILED,
            super::NOT_RUN,
            super::NO_TESTS,
        ];
        let stores = [kept::PASSED, kept::FAILED, kept::NOT_RUN, kept::NO_TESTS];
        assert_eq!(ours, stores);
        assert_eq!(super::INTERRUPTED, kept::INTERRUPTED);
    }
}
