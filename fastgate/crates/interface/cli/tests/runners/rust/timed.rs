//! A case whose stdout carries another harness's summary as well as its own, as one does when it
//! starts a test binary of its own that shares its stdout. Its time is the longest summary that
//! reads as its outcome, and a case with no such summary is held to the wall time of its process.

use super::{project, run_output};
use crate::common::commit;
use serde_json::Value;

/// `quick` and `slow` each start a child that prints a summary of another outcome on lines of its
/// own, as a nested test binary does, so the case's stdout gives no time of its own; `slow` takes
/// longer than the one-second budget.
const CASES: &str = r#"
#[cfg(test)]
mod tests {
    fn nested(seconds: &str) {
        let shown = format!(
            "sleep {seconds}; printf '\\nrunning 1 test\\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\\n'"
        );
        let child = std::process::Command::new("sh").args(["-c", &shown]).status();
        assert!(child.unwrap().success());
    }

    #[test]
    fn quick() {
        nested("0");
    }

    #[test]
    fn slow() {
        nested("1.2");
    }
}
"#;

#[test]
fn a_case_with_no_time_of_its_own_is_held_to_its_wall_time() {
    let sample = project(CASES);
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '1s'\n",
    )
    .unwrap();
    commit(root, "a one-second budget");
    let out = run_output(&sample, &[]);
    let report: Value = serde_json::from_slice(&out.stdout).expect("a report");
    let said = report.to_string();
    let cases = &report["targets"][0]["cases"];
    assert_eq!(
        cases["passed"], 1,
        "the quick case passes within its wall time: {said}"
    );
    assert!(!said.contains("with no time"), "{said}");
    // Its wall time is over the budget, so it is over budget, as a timed case would be; on a
    // machine that may be over-full it is left unjudged for that reason.
    assert!(said.contains("ran over their `case-limit`"), "{said}");
    assert_ne!(out.status.code(), Some(0), "{said}");
}
