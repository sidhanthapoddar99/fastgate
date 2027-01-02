//! A target that its run stopped, because another one failed first, showed nothing. So its next run
//! says that it was stopped, and the pass of a part of it still counts.

use super::whole::{CHECK, NOTE, Project};
use crate::common::{FIXED_QUEUE, commit, document, target};
use serde_json::Value;
use std::fs;

const FIRST: &str = "app.first";
const PART: [&str; 3] = [CHECK, "--filter", "1.txt"];

/// While `.git` holds the file `hold`, `app.unit` waits in its first file, and `app.first` fails as
/// soon as it does.
fn project() -> Project {
    let mut project = Project::custom(
        "paths: ['**']\ncustom:\n  unit:\n    type: test\n    parallel: false\n    \
         each: ['cases/*.txt']\n    run: [sh, note, '{file}']\n    reads: []\n  \
         first: { type: test, run: [sh, first], reads: [] }\n",
    );
    project.sample.machine("cpu=4 memory=2GiB");
    project.capacity = Some(FIXED_QUEUE);
    project.write("note", NOTE);
    let fails = "[ -e 'GIT/hold' ] || exit 0\n\
                 while [ ! -e 'GIT/ready' ]; do sleep 0.05; done\nexit 1\n";
    project.write("first", fails);
    project.write("cases/1.txt", "one");
    project.write("cases/2.txt", "two");
    commit(project.root(), "a target that fails beside another one");
    project
}

#[track_caller]
fn run(project: &Project, words: &[&str], exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    command
        .envs(project.capacity)
        .args(["run", "--only", "tests", "--json"]);
    let out = command.args(words).output().expect("the binary runs");
    let (report, ended) = document(&out);
    assert_eq!(ended, exit, "{words:?}: {report}");
    report
}

#[track_caller]
fn stopped(project: &Project) {
    project.write(".git/hold", "");
    let report = run(project, &[CHECK, FIRST], 1);
    let state = &target(&report, CHECK)["state"];
    assert_eq!(state, "fail_fast_after_exec", "{report}");
    for mark in ["hold", "ready"] {
        fs::remove_file(project.git.join(mark)).expect("removed");
    }
}

#[test]
fn a_target_stopped_by_another_ones_failure_says_so_and_takes_no_pass_away() {
    let project = project();
    stopped(&project);
    let report = run(&project, &[CHECK], 0);
    let why = target(&report, CHECK)["cache"]["why"].to_string();
    assert!(why.contains("it was stopped before it ended"), "{why}");

    project.write("data/input.txt", "two");
    run(&project, &PART, 0);
    stopped(&project);
    let report = run(&project, &PART, 0);
    let reused = &target(&report, CHECK)["reused"];
    assert!(reused.is_object(), "{report}");
}
