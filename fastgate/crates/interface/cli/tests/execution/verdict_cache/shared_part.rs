//! A part that two chosen targets run. It is one job for each of them, so it runs for both, and a
//! pass of it answers for both when their steps are the same.

use super::whole::{NOTE, Project};
use crate::common::{commit, document};
use serde_json::Value;

/// A step that every run takes, and one that also stops the targets from running side by side.
const STEP: &str = "[step.make]\ncommand = ['true']\ninputs = ['data/input.txt']\n";
const SERIAL: &str = "[step.make]\ncommand = ['cp', 'data/input.txt', 'made']\n\
                      inputs = ['data/input.txt']\noutputs = ['made']\n";

/// Two targets that run the part `t`, after the steps that `one` and `two` name.
fn project(step: &str, one: &str, two: &str) -> Project {
    let parent = |name, steps| {
        format!("[target.{name}]\nrunner = 'parts'\nparts = ['t']\nneeds = [{steps}]\n")
    };
    let config = format!(
        "[boundary.code]\npaths = ['note', 'data/**']\n[target.t]\nboundary = 'code'\n\
         selection = 'opt-in'\nrunner = 'command'\ncommand = ['sh', 'note']\n{}{}{step}",
        parent("one", one),
        parent("two", two)
    );
    let project = Project::command(&config);
    project.write(".gitignore", "/made\n");
    commit(project.root(), "the ignored output");
    project
}

/// How often the part ran in `fastgate run` with `args`, which ends with `exit`, and the report.
#[track_caller]
fn ran(project: &Project, args: &[&str], exit: i32) -> (usize, Value) {
    let before = project.ran();
    let mut command = project.sample.kept_command();
    let out = command.args(["run", "--json"]).args(args).output();
    let (report, ended) = document(&out.expect("the binary runs"));
    assert_eq!(ended, exit, "{args:?}: {report}");
    (project.ran() - before, report)
}

#[test]
fn a_pass_of_a_part_answers_both_targets_that_run_it() {
    for (step, needs) in [("", ""), (STEP, "'make'"), (SERIAL, "'make'")] {
        let project = project(step, needs, needs);
        let (count, report) = ran(&project, &["one", "two"], 0);
        assert_eq!(count, 2, "nothing is known yet, {step}: {report}");
        for args in [&["one", "two"][..], &["two"], &["one"]] {
            let (count, report) = ran(&project, args, 0);
            assert_eq!(count, 0, "{args:?}, {step}: {report}");
        }
        project.write("data/input.txt", "edited");
        let (count, report) = ran(&project, &["one", "two"], 0);
        assert_eq!(count, 2, "an edit, {step}: {report}");
        let (count, report) = ran(&project, &["--changed", "HEAD"], 0);
        assert_eq!(count, 0, "the edit passed, {step}: {report}");
    }
}

/// The step of one target may make what the part reads, so its pass says nothing of the other.
#[test]
fn a_part_after_other_steps_runs_for_each_target() {
    let project = project(STEP, "'make'", "");
    for round in ["first", "second"] {
        let (count, report) = ran(&project, &["one", "two"], 0);
        assert_eq!(count, 2, "{round}: {report}");
    }
}

/// The first of the two is green, and the other one red over the same files.
#[test]
fn a_part_that_is_red_for_the_second_of_its_targets_keeps_no_pass() {
    for (step, needs) in [("", ""), (SERIAL, "'make'")] {
        let project = project(step, needs, needs);
        project.write(
            "note",
            &format!("{NOTE}[ -e 'GIT/calm' ] || mkdir 'GIT/first'\n"),
        );
        commit(project.root(), "a test that is red once");
        let (count, report) = ran(&project, &["--no-fail-fast", "one", "two"], 1);
        assert_eq!(count, 2, "{step}: {report}");
        project.write(".git/calm", "");
        let (count, report) = ran(&project, &["one", "two"], 0);
        assert_eq!(count, 2, "{step}: {report}");
    }
}
