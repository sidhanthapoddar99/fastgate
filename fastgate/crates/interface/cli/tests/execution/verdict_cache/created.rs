//! Ignored files that a run creates. One that the committed config says the target writes stands
//! as the run left it, so the next run reuses the pass. Any other file that appears during a run
//! is new to the key, so the next run starts the test.

use super::left_behind::left;
use super::whole::{COMMAND, NOTE, Project, why};
use crate::common::{commit, target};
use std::fs;

/// Writes `gen/made.txt` with the same bytes when it is not there, as a test that builds its data
/// once and reads it on later runs.
pub(super) const MAKES: &str =
    "[ -e gen/made.txt ] || { mkdir -p gen; printf made > gen/made.txt; }\n";

/// A suite whose command runs `script`, with the ignored `gen/` counted and `extra` at the end of
/// its target's table.
pub(super) fn creates(script: &str, extra: &str) -> Project {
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
        // The next run reuses, so the run warns of nothing it left.
        assert!(left(&report).is_empty(), "{line}: {report}");
        project.reused("the run after the one that created the file");
        project.write("gen/made.txt", "edited");
        project.fresh_once("an edit to the created file");
        fs::remove_file(project.root().join("gen/made.txt")).expect("removed");
        project.fresh_once("the created file deleted");
        project.reused("the file as the run created it again");
    }
}

/// The other run began when the file was there and failed over it. The green one began earlier, so it
/// does not answer for the file as that failure left it.
#[test]
fn a_failure_over_the_created_file_ends_the_pass_of_the_run_that_created_it() {
    let extra =
        "rewrites = ['gen/made.txt']\nparallel = false\n[machine]\ncpu = '4'\nmemory = '2GiB'\n";
    let mut project = creates(MAKES, extra);
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.write("note", &format!("{MAKES}{NOTE}[ ! -e 'GIT/fail' ]\n"));
    commit(project.root(), "a suite that waits once its data is there");
    let report = project.run_held(|project| {
        fs::remove_file(project.git.join("hold")).expect("removed");
        project.write(".git/fail", "");
        let mut command = project.sample.kept_command();
        let command = command.envs(project.capacity).args(["run", "t"]);
        let out = command.output().expect("the binary runs");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        fs::remove_file(project.git.join("fail")).expect("removed");
        project.write(".git/hold", "");
    });
    assert!(project.root().join("gen/made.txt").is_file(), "{report}");
    project.fresh_once("another run failed over the created file");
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
    let report = project.fresh("the first run");
    let said = left(&report);
    assert_eq!(said.len(), 1, "{report}");
    assert!(
        said[0].contains("`gen/other.txt` appeared, which Git does not track"),
        "{report}"
    );
    // A file that no line declares may differ again, so no reuse is promised.
    assert!(!said[0].contains("reuses"), "{report}");
    project.fresh("the undeclared file the first run created");
    project.reused("both files as the second run found them");

    let project = creates(MAKES, "rewrites = ['gen/made.txt']\n");
    let report = project.run_held(|project| project.write("gen/added.txt", "added"));
    assert!(
        left(&report)
            .iter()
            .any(|said| said.contains("`gen/added.txt`")),
        "{report}"
    );
    project.fresh("a file another program added during the run");
    project.reused("every file as the second run found it");
}

/// Past the bound of the files a warning names: a build that writes many declaration files in
/// many new folders, which a glob in `rewrites` declares, keeps its pass for the next run.
#[test]
fn many_declared_files_in_new_folders_keep_the_pass_for_the_next_run() {
    let make = "[ -e gen/m1 ] || { i=1; while [ $i -le 10 ]; do mkdir -p gen/m$i/types; j=1; \
                while [ $j -le 8 ]; do printf made > gen/m$i/types/f$j.d.ts; j=$((j+1)); done; \
                i=$((i+1)); done; }\n";
    let project = creates(make, "rewrites = ['gen/**']\n");
    let report = project.fresh("the first run");
    assert!(why(&report).contains("was stored"), "{report}");
    assert!(left(&report).is_empty(), "{report}");
    project.reused("the eighty files as the first run made them");
}

#[test]
fn the_first_edit_compares_with_the_pass_after_declared_creation() {
    let project = creates(MAKES, "rewrites = ['gen/made.txt']\n");
    let first = project.fresh("writes the declared file");
    project.write("gen/made.txt", "edited");
    let report = project.fresh("edit before the next lookup");
    let detail = &target(&report, "t")["cache"]["changed_ignored"];
    assert_eq!(detail["origin"], first["run_id"], "{report}");
    assert_eq!(
        detail["paths"],
        serde_json::json!([
            {"path": "gen/made.txt", "change": "changed"}
        ])
    );
}
