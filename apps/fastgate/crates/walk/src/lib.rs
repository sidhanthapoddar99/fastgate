//! Turns a recorded question log into a shape, after the run's processes have retired.
//!
//! It walks every asked path component by component, checks each recorded outcome and kernel name
//! against the object it finds, reads executable headers, places each path under its root, and
//! credits an answer to the run only when it holds proof of that object from before the run
//! started to after it ended. It accounts for the run's own writes and its declared scratch, lists
//! what a unit enrols, and audits the witness that the record is whole.

// Each dependency the crate declares but no code calls yet is held here, so Cargo's
// unused-dependency lint stays quiet. Remove a line once code uses the crate.
use fastgate_answer as _;
use fastgate_diag as _;
use fastgate_observe as _;
use fastgate_tree as _;

#[cfg(test)]
mod tests {
    use fastgate_process::scratch::Scratch;
    use std::path::{Path, PathBuf};

    /// A run's scratch, or the process crate's error, which this crate passes on as its own.
    fn scratch(home: &Path, run: &str) -> fastgate_diag::Result<Scratch> {
        Scratch::start(home, run, &mut Vec::new())
    }

    /// A test here that traces a real child launches it through the process crate, so a test run
    /// of this crate alone must take scratch from the fixture runtime, never the account's. The
    /// fixture folder is on disk, so scratch is either refused there as not tmpfs, or made there.
    #[test]
    fn a_test_run_of_this_crate_alone_keeps_scratch_in_the_fixture_runtime() {
        let fixture = PathBuf::from(
            std::env::var_os("FG_TEST_RUNTIME").expect("the checkout's Cargo config names one"),
        );
        let home = tempfile::tempdir().expect("home");
        let run = format!("walk-isolation-{}", std::process::id());
        match scratch(home.path(), &run) {
            Ok(scratch) => assert!(
                scratch.path().starts_with(&fixture),
                "{}",
                scratch.path().display()
            ),
            Err(fault) => assert!(
                fault.cause.contains(&fixture.display().to_string()),
                "{fault}"
            ),
        }
    }
}
