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
pub(super) fn project(step: &str, one: &str, two: &str) -> Project {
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

/// One of the two is green, and the other one red over the same files. Red once in a run is red,
/// whichever came first and whether the two run one after another or side by side.
#[test]
fn a_part_that_is_red_for_one_of_its_targets_keeps_no_pass() {
    let first = "if mkdir 'GIT/first' 2> /dev/null; then exit 1; fi\n";
    let second = "mkdir 'GIT/first'\n";
    let alone = "[machine]\ncpu = '1'\n";
    let serial = (SERIAL, "'make'");
    for (step, red) in [
        (("", ""), first),
        (("", ""), second),
        // With one thread, the second target would find the pass of the first.
        ((alone, ""), first),
        (serial, first),
        (serial, second),
    ] {
        for older in [false, true] {
            let (step, needs) = step;
            red_once(&project(step, needs, needs), red, older);
        }
    }
}

/// Runs both targets of `project` with a test that `red` makes red for one of them, over an `older`
/// pass or none.
pub(super) fn red_once(project: &Project, red: &str, older: bool) {
    project.write("note", &format!("{NOTE}[ -e 'GIT/calm' ] && exit 0\n{red}"));
    commit(project.root(), "a test that is red once");
    let mut args = vec!["--no-fail-fast", "one", "two"];
    if older {
        project.write(".git/calm", "");
        assert_eq!(ran(project, &["one"], 0).0, 1, "nothing is known yet");
        assert_eq!(ran(project, &["one"], 0).0, 0, "the older pass answers");
        std::fs::remove_file(project.root().join(".git/calm")).expect("removed");
        args.insert(0, "--no-cache");
    }
    let (count, report) = ran(project, &args, 1);
    assert_eq!(count, 2, "{red}: {report}");
    project.write(".git/calm", "");
    let (count, report) = ran(project, &["one"], 0);
    assert_eq!(count, 1, "no pass, {older}, {red}: {report}");
}

/// A target that is named beside the one that runs it as a part runs once, as that part.
#[test]
fn a_target_named_beside_the_one_that_runs_it_runs_once() {
    for step in ["", SERIAL] {
        let project = project(step, if step.is_empty() { "" } else { "'make'" }, "");
        for (round, names) in [["one", "t"], ["t", "one"]].into_iter().enumerate() {
            project.write("data/input.txt", &format!("{round}"));
            let (count, report) = ran(&project, &names, 0);
            assert_eq!(count, 1, "{names:?}, {step}: {report}");
        }
    }
}
