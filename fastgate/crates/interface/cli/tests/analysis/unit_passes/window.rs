//! A check whose scan window saw a change keeps no pass, even when the changed file is one no key
//! holds.

use super::Project;

/// Checks `py` once, and expects FG9013 for the reason `cause` names.
#[track_caller]
fn refused(project: &Project, cause: &str) {
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    let said = doc["diagnostics"][0]["cause"].as_str().unwrap_or_default();
    assert!(said.contains(cause), "{cause}: {doc}");
}

#[test]
fn a_check_that_ends_fg9013_leaves_no_pass_for_the_next_one() {
    let project = Project::new();
    // Git ignores `out/`, and the tool never says it read it, so no key holds the file.
    project.write("out/log", "one\n");
    project.write(".git/during", "echo two > ../out/log\n");
    refused(&project, "changed");
    project.write(".git/during", "true\n");
    project.settled("py", "the window failed");
}
