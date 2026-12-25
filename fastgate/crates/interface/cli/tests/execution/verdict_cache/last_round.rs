//! A target whose stored pass answered before another target of the same run wrote what it reads. The
//! run starts it once at the end, unless something else kept the run from ending green.

use super::whole::{CHECK, CUSTOM, Project};
use crate::common::{document, target};
use serde_json::Value;
use std::fs;

const WRITER: &str = "script.writer";

/// `app.unit` reads `out/made`, which `script.writer` makes from `text`. `beside` is a third check
/// or nothing: with it a coordinator runs the two that are left, and without it one process does.
fn project(beside: &str) -> Project {
    let app = CUSTOM
        .replace("paths: ['**']", "paths: ['**', '!write', '!text']")
        .replace("reads: []", "reads: [out/made]");
    let script = format!(
        "paths: [write, text]\ncustom:\n  \
         writer: {{ type: test, run: [sh, write], reads: [] }}\n{beside}"
    );
    let project = Project::custom_with(&[
        ("boundaries/app.yaml", &app),
        ("boundaries/script.yaml", &script),
    ]);
    project.write(".gitignore", "out/\n");
    project.write("out/made", "one");
    project.write("text", "one");
    project.write(
        "write",
        "echo run >> 'GIT/written'\ncat text > out/new\nmv out/new out/made\n[ ! -e 'GIT/red' ]\n",
    );
    project
}

const BESIDE: &str = "  beside: { type: test, run: [cat, text], reads: [] }\n";

fn run(project: &Project, exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    let out = command.args(["run", "--json", "--no-fail-fast"]).output();
    let (report, ended) = document(&out.expect("the binary runs"));
    assert_eq!(ended, exit, "{report}");
    report
}

/// Runs until both have a pass, and gives how often each of them ran for it. The first run starts
/// them together, so `app.unit` sees its input change there and keeps no pass.
fn settled(project: &Project) -> (usize, usize) {
    run(project, 0);
    run(project, 0);
    let ran = (project.ran(), written(project));
    run(project, 0);
    assert_eq!((project.ran(), written(project)), ran, "all reused");
    ran
}

fn written(project: &Project) -> usize {
    let notes = fs::read_to_string(project.git.join("written"));
    notes.unwrap_or_default().lines().count()
}

fn said<'r>(report: &'r Value, code: &str) -> Option<&'r Value> {
    let said = report["diagnostics"].as_array().expect("diagnostics");
    said.iter().find(|said| said["code"] == code)
}

#[test]
fn a_target_whose_answer_was_taken_back_runs_once_at_the_end() {
    for beside in ["", BESIDE] {
        let project = project(beside);
        let (t, writer) = settled(&project);
        project.write("text", "two");
        let report = run(&project, 0);
        let ran = (project.ran(), written(&project));
        assert_eq!(ran, (t + 1, writer + 1), "{report}");
        for name in [CHECK, WRITER] {
            let row = target(&report, name);
            assert_eq!(row["status"], "passed", "{report}");
            assert!(row["reused"].is_null(), "{name} ran in this run: {report}");
        }
        let told = said(&report, "FG6036").expect("a word of it");
        assert_eq!(told["severity"], "warning", "{report}");
        run(&project, 0);
        assert_eq!((project.ran(), written(&project)), ran, "all reused");
    }
}

/// The last round is answered by the passes that this very run stored.
#[test]
fn the_text_calls_nothing_reused_that_ran_before_the_last_round() {
    for beside in ["", BESIDE] {
        let project = project(beside);
        let (t, writer) = settled(&project);
        project.write("text", "two");
        let mut command = project.sample.kept_command();
        let out = command.args(["run", "--agent", "--no-fail-fast"]).output();
        let out = out.expect("the binary runs");
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{said}");
        assert_eq!((project.ran(), written(&project)), (t + 1, writer + 1));
        assert!(said.contains("green"), "{said}");
        assert!(!said.contains("reused"), "{said}");
    }
}

/// A flaky target would be green in a second round.
#[test]
fn a_red_target_of_the_run_never_runs_again_for_the_sake_of_another() {
    for beside in ["", BESIDE] {
        let project = project(beside);
        let (t, writer) = settled(&project);
        project.write("text", "two");
        project.write(".git/red", "");
        let report = run(&project, 3);
        let ran = (project.ran(), written(&project));
        assert_eq!(ran, (t, writer + 1), "{report}");
        assert_eq!(target(&report, WRITER)["status"], "failed", "{report}");
        assert_eq!(target(&report, CHECK)["status"], "not_run", "{report}");
        let told = said(&report, "FG6036").expect("a word of it");
        assert_eq!(told["severity"], "error", "{report}");
    }
}

#[test]
fn a_target_that_is_red_at_the_end_makes_the_run_red() {
    let project = project("");
    let reads = "echo run >> 'GIT/ran'\ngrep -q one out/made\n";
    project.write("note", reads);
    let (t, writer) = settled(&project);
    project.write("text", "two");
    let report = run(&project, 1);
    let ran = (project.ran(), written(&project));
    assert_eq!(ran, (t + 1, writer + 1), "{report}");
    assert_eq!(target(&report, CHECK)["status"], "failed", "{report}");
}
