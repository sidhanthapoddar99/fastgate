//! Ignored files that a run creates. One that the committed config says the target writes stands
//! as the run left it, so the next run reuses the pass. Any other file that appears during a run
//! is new to the key, so the next run starts the test.

use super::whole::{COMMAND, NOTE, Project, why};
use crate::common::commit;
use std::fs;

/// Writes `gen/made.txt` with the same bytes when it is not there, as a test that builds its data
/// once and reads it on later runs.
const MAKES: &str = "[ -e gen/made.txt ] || { mkdir -p gen; printf made > gen/made.txt; }\n";

/// A suite whose command runs `script`, with the ignored `gen/` counted and `extra` at the end of
/// its target's table.
fn creates(script: &str, extra: &str) -> Project {
    let project = Project::command(&format!("include = ['gen/**']\n{COMMAND}{extra}"));
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("note", &format!("{NOTE}{script}"));
    commit(project.root(), "a suite that creates its data");
    project
}

#[test]
fn a_declared_file_that_the_run_creates_keeps_the_pass_for_the_next_run() {
    let lines = [
        "rewrites = ['gen/made.txt']\n",
        "rewrites = ['gen/*.txt']\n",
    ];
    for line in lines {
        let project = creates(MAKES, line);
        let report = project.fresh("the first run");
        assert!(why(&report).contains("was stored"), "{line}: {report}");
        project.reused("the run after the one that created the file");
        project.write("gen/made.txt", "edited");
        project.fresh_once("an edit to the created file");
        fs::remove_file(project.root().join("gen/made.txt")).expect("removed");
        project.fresh_once("the created file deleted");
        project.reused("the file as the run created it again");
    }
}

/// With no line that declares the file, it is an input that the first run did not see.
#[test]
fn an_undeclared_file_that_the_run_creates_starts_the_next_run() {
    let project = creates(MAKES, "");
    project.fresh("the first run");
    let report = project.fresh("the file the first run created");
    assert!(why(&report).contains("was stored"), "{report}");
    project.reused("the file as the second run found it");
}

/// One undeclared file is enough: the run's own, or one that another program adds while it runs.
#[test]
fn an_undeclared_file_beside_a_declared_one_starts_the_next_run() {
    let both = format!("{MAKES}[ -e gen/other.txt ] || printf other > gen/other.txt\n");
    let project = creates(&both, "rewrites = ['gen/made.txt']\n");
    project.fresh("the first run");
    project.fresh("the undeclared file the first run created");
    project.reused("both files as the second run found them");

    let project = creates(MAKES, "rewrites = ['gen/made.txt']\n");
    project.run_held(|project| project.write("gen/added.txt", "added"));
    project.fresh("a file another program added during the run");
    project.reused("every file as the second run found it");
}
