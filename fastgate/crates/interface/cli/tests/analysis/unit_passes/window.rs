//! A check whose scan window fails keeps no pass, even when the file that failed it is one no key
//! holds.

use super::Project;
use std::fs;
use std::os::unix::fs::PermissionsExt;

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

    let log = project.root().join("out/log");
    fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();
    project.write("app/a.py", "a = 3\n");
    refused(&project, "permission denied");
    fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();
    project.settled("py", "the window could not be read");
}

/// A unit watches only the files it names. A tracked file that no unit names, edited while one
/// runs, still stops the verdict, and that check keeps no pass.
#[test]
fn a_tracked_file_outside_every_unit_that_changes_while_one_runs_stops_the_verdict() {
    let project = Project::new();
    project.write(".git/during", "echo two >> ../notes.md\n");
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    project.write(".git/during", "true\n");
    project.settled("ts", "a file outside every unit changed during the check");
}

#[test]
fn a_tracked_incidental_file_can_change_under_fastignore() {
    let project = Project::new();
    project.write(".fastignore", "/src/lib.rs\n");
    crate::common::git(project.root(), &["add", ".fastignore"]);
    crate::common::git(
        project.root(),
        &["commit", "-qm", "exclude generated source"],
    );
    project.write(".git/during", "echo two >> ../src/lib.rs\n");
    project.settled("py", "the generated file is outside the unit");
    assert!(
        fs::read_to_string(project.root().join("src/lib.rs"))
            .unwrap()
            .contains("two")
    );
}

/// Another checkout's package install links the same file into its own folder. That moves the
/// file's change time and nothing else, so the verdict stands.
#[test]
fn a_file_linked_into_another_checkout_while_a_check_runs_leaves_the_verdict() {
    let project = Project::new();
    let other = tempfile::tempdir().unwrap();
    project.write("out/index.d.ts", "one\n");
    let link = format!("ln ../out/index.d.ts '{}/copy'\n", other.path().display());
    project.write(".git/during", &link);
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 0, "{doc}");
    assert!(other.path().join("copy").exists(), "the tool made the link");

    // An edit in place through the other name reaches this checkout's file too.
    project.write("app/a.py", "a = 4\n");
    let edit = format!("echo two > '{}/copy'\n", other.path().display());
    project.write(".git/during", &edit);
    refused(&project, "index.d.ts");
}

/// A unit's own source is no package file, so any moved stamp on it still stops the verdict.
#[test]
fn a_source_of_the_unit_linked_elsewhere_while_it_runs_still_stops_the_verdict() {
    let project = Project::new();
    let other = tempfile::tempdir().unwrap();
    let link = format!("ln a.py '{}/copy'\n", other.path().display());
    project.write(".git/during", &link);
    refused(&project, "changed");
    assert!(other.path().join("copy").exists(), "the tool made the link");
}
