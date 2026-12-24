//! A folder that a step makes new before its target starts. What the test reads there counts as it
//! does in a folder that was there before.

use super::whole::{Project, why};
use crate::common::{commit, document, target};
use serde_json::Value;
use std::fs;

/// Two lanes of the note and `data`. Each test reads `data/dist/made`.
const LANES: &str = "[boundary.fixture]\npaths = ['note', 'data/**']\n\
                     [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\nneeds = NEEDS\n\
                     [target.u]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\nneeds = NEEDS\n";
/// Notes the run, holds it while `hold` is there, and reads the file.
const READS: &str = "echo run >> 'GIT/ran'\ngrep -q good data/dist/made || exit 1\n\
                     if [ -e 'GIT/hold' ]; then : > 'GIT/ready'; \
                     while [ ! -e 'GIT/release' ]; do sleep 0.05; done; fi\n\
                     cat data/dist/made\n";
const SAID: &str = "inputs = ['seed/input.txt']\noutputs = ['data/dist/**']\n";

fn step(name: &str, command: &str, says: &str) -> String {
    format!("[step.{name}]\ncommand = ['sh', '-c', '{command}']\n{says}")
}

/// A project whose targets need the `steps`. Git ignores `data/dist`.
fn project(needs: &str, steps: &[String]) -> Project {
    let lanes = LANES.replace("NEEDS", needs);
    let project = Project::command(&format!("{lanes}{}", steps.concat()));
    project.write(".gitignore", "/target\n/data/dist\n");
    project.write("seed/input.txt", "good");
    project.write("note", READS);
    commit(project.root(), "a step before the tests");
    project
}

/// One run of both targets, which share their steps: how many were reused, and the exit.
fn both(project: &Project) -> (usize, i32, Value) {
    let mut command = project.sample.kept_command();
    let out = command
        .args(["run", "--json", "--no-fail-fast", "t", "u"])
        .output();
    let (report, exit) = document(&out.expect("the binary runs"));
    let reused = |name: &&str| !target(&report, name)["reused"].is_null();
    let count = ["t", "u"].iter().filter(|name| reused(name)).count();
    (count, exit, report)
}

/// The step makes the file only where it is missing, so an edit of the file stays, and the next run
/// has to read it.
#[test]
fn a_file_in_a_folder_that_a_step_made_new_counts_once_a_test_read_it() {
    let makes = "mkdir -p data/dist; [ -f data/dist/made ] || cp seed/input.txt data/dist/made";
    for says in [SAID, "inputs = ['seed/input.txt']\n"] {
        let project = project("['make']", &[step("make", makes, says)]);
        project.fresh_once("the first run makes the folder");
        project.write("data/dist/made", "bad");
        let (reused, exit, report) = both(&project);
        assert_eq!((reused, exit), (0, 1), "{says}: {report}");

        fs::remove_dir_all(project.root().join("data/dist")).expect("removed");
        project.write("seed/input.txt", "good again");
        let (reused, exit, report) = both(&project);
        assert_eq!((reused, exit), (0, 0), "{says}: {report}");
        assert_eq!(both(&project).0, 2, "{says}");
        project.write("data/dist/made", "bad");
        let (reused, exit, report) = both(&project);
        assert_eq!((reused, exit), (0, 1), "two targets, {says}: {report}");
    }
}

#[test]
fn a_file_in_a_new_folder_that_moves_during_the_test_costs_the_pass() {
    let makes = "mkdir -p data/dist; cp seed/input.txt data/dist/made";
    let project = project("['make']", &[step("make", makes, SAID)]);
    let report = project.run_held(|project| project.write("data/dist/made", "good, by another"));
    assert!(!why(&report).contains("was stored"), "{report}");
    project.fresh_once("nothing was stored for the changed file");
}
