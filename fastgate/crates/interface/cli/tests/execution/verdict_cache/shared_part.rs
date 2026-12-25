//! A part that two chosen targets run. It is one job for each of them, so it runs for both, and a
//! pass of it answers for both.

use super::whole::{NOTE, Project};
use crate::common::{commit, document};
use serde_json::Value;

/// Two targets that run the part `t`, on a machine with the settings `machine`.
fn project(machine: &str) -> Project {
    let parent = |name| format!("[target.{name}]\nrunner = 'parts'\nparts = ['t']\n");
    Project::command(&format!(
        "[boundary.code]\npaths = ['note', 'data/**']\n[target.t]\nboundary = 'code'\n\
         selection = 'opt-in'\nrunner = 'command'\ncommand = ['sh', 'note']\n{}{}{machine}",
        parent("one"),
        parent("two")
    ))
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
    let project = project("");
    let (count, report) = ran(&project, &["one", "two"], 0);
    assert_eq!(count, 2, "nothing is known yet: {report}");
    for args in [&["one", "two"][..], &["two"], &["one"]] {
        let (count, report) = ran(&project, args, 0);
        assert_eq!(count, 0, "{args:?}: {report}");
    }
    project.write("data/input.txt", "edited");
    let (count, report) = ran(&project, &["one", "two"], 0);
    assert_eq!(count, 2, "an edit: {report}");
    let (count, report) = ran(&project, &["--changed", "HEAD"], 0);
    assert_eq!(count, 0, "the edit passed: {report}");
}

/// One of the two is green, and the other one red over the same files. Red once in a run is red,
/// whichever came first and whether the two run one after another or side by side.
#[test]
fn a_part_that_is_red_for_one_of_its_targets_keeps_no_pass() {
    let first = "if mkdir 'GIT/first' 2> /dev/null; then exit 1; fi\n";
    let second = "mkdir 'GIT/first'\n";
    let alone = "[machine]\ncpu = '1'\n";
    // With one thread, the second target would find the pass of the first.
    for (machine, red) in [("", first), ("", second), (alone, first)] {
        for older in [false, true] {
            red_once(machine, red, older);
        }
    }
}

/// Runs both targets with a test that `red` makes red for one of them, over an `older` pass or none.
fn red_once(machine: &str, red: &str, older: bool) {
    let project = project(machine);
    project.write("note", &format!("{NOTE}[ -e 'GIT/calm' ] && exit 0\n{red}"));
    commit(project.root(), "a test that is red once");
    let mut args = vec!["--no-fail-fast", "one", "two"];
    if older {
        project.write(".git/calm", "");
        assert_eq!(ran(&project, &["one"], 0).0, 1, "nothing is known yet");
        assert_eq!(ran(&project, &["one"], 0).0, 0, "the older pass answers");
        std::fs::remove_file(project.root().join(".git/calm")).expect("removed");
        args.insert(0, "--no-cache");
    }
    let (count, report) = ran(&project, &args, 1);
    assert_eq!(count, 2, "{machine}{red}: {report}");
    project.write(".git/calm", "");
    let (count, report) = ran(&project, &["one"], 0);
    assert_eq!(count, 1, "no pass, {older}, {machine}{red}: {report}");
}

/// A target that is named beside the one that runs it as a part runs once, as that part.
#[test]
fn a_target_named_beside_the_one_that_runs_it_runs_once() {
    let project = project("");
    for (round, names) in [["one", "t"], ["t", "one"]].into_iter().enumerate() {
        project.write("data/input.txt", &format!("{round}"));
        let (count, report) = ran(&project, &names, 0);
        assert_eq!(count, 1, "{names:?}: {report}");
    }
}
