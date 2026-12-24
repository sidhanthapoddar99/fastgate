//! What a run of a suite tool reserves, and the stage it reports.

use super::{Project, case};

/// The tool starts one worker, so every other thread would only keep other runs waiting.
#[test]
fn a_run_reserves_no_more_threads_than_its_tool_may_use() {
    for runner in ["vitest", "jest"] {
        let project = Project::new(&format!("runner = '{runner}'\nparallel = false"));
        project.reports(&[&case("adds", "passed", 1)]);
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(doc["width"], 1, "{doc:#}");
    }
}
