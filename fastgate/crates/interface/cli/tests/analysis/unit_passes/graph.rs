//! What the project's run graph would have done with a check, laid beside what its passes did.

use super::Project;
use serde_json::Value;
use std::fs;

/// What the graph would have done with the one unit of `doc`, and why.
fn graph(doc: &Value) -> (&str, &str) {
    let graph = &doc["units"][0]["cache"]["graph"];
    let text = |field: &str| graph[field].as_str().unwrap_or_default();
    (text("result"), text("why"))
}

/// The passes know nothing of a failure but that it ended them. The graph keeps it as a result, and
/// a tool that found something says what it covered.
#[test]
fn a_red_check_is_a_result_of_its_own_and_no_green_answers_after_it() {
    for unit in ["ts", "py"] {
        let project = Project::new();
        project.write(".git/fail", "");
        let red = || {
            let (doc, exit) = project.check(unit);
            assert_eq!(exit, 1, "{unit}: {doc}");
            doc
        };
        let none = "there is no run graph yet";
        assert_eq!(graph(&red()), ("both_run", none), "{unit}");
        let failed = "this work failed, or its run was lost, since its last green";
        assert_eq!(graph(&red()), ("both_run", failed), "{unit}");

        fs::remove_file(project.root().join(".git/fail")).unwrap();
        let green = project.fresh(unit, "the finding is gone");
        assert_eq!(graph(&green), ("both_run", failed), "{unit}: {green}");
        let again = project.reused(unit, "nothing changed");
        assert_eq!(graph(&again), ("both_reuse", ""), "{unit}: {again}");
    }
}
