//! A red result cannot answer another run.

use super::Project;
use std::fs;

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
        red();
        let failed = red();
        let why = failed["units"][0]["cache"]["why"].as_str().unwrap();
        assert!(
            why.contains("this work failed, or its run was lost, since its last green"),
            "{failed}"
        );
        fs::remove_file(project.root().join(".git/fail")).unwrap();
        project.fresh(unit, "the finding is gone");
        project.reused(unit, "nothing changed");
    }
}
