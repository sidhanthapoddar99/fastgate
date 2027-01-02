//! A run whose own output goes to a file of the checkout. That file differs in each run and is no
//! change of the project. Any other file counts as always, and so does one that Git tracks.

use super::whole::{CARGO, CHECK, CUSTOM, NOTE, Project};
use crate::common::{assert_moved, commit};
use serde_json::Value;
use std::fs::{self, File};
use std::process::{Command, Stdio};

/// Which of the command's two streams go to the file.
#[derive(Clone, Copy, Debug)]
enum Sent {
    Out,
    Err,
    Both,
}

fn send(command: &mut Command, sent: Sent, file: File) {
    let copy = file.try_clone().expect("a second handle");
    match sent {
        Sent::Out => command.stdout(file).stderr(Stdio::null()),
        Sent::Err => command.stdout(Stdio::null()).stderr(file),
        Sent::Both => command.stdout(file).stderr(copy),
    };
}

impl Project {
    /// Runs fastgate with its output in the file `to`, and gives how often the test ran.
    #[track_caller]
    fn sending(&self, args: &[&str], sent: Sent, to: &str) -> usize {
        let before = self.ran();
        let (exit, said) = self.sent(args, sent, to);
        assert_eq!(exit, Some(0), "{args:?} {sent:?}: {said}");
        self.ran() - before
    }

    fn sent(&self, args: &[&str], sent: Sent, to: &str) -> (Option<i32>, String) {
        let file = File::create(self.root().join(to)).expect("the output's file");
        self.sent_to(args, sent, to, file)
    }

    fn sent_to(&self, args: &[&str], sent: Sent, to: &str, file: File) -> (Option<i32>, String) {
        let mut command = self.sample.kept_command();
        send(command.args(args), sent, file);
        let status = command.status().expect("the binary runs");
        let said = fs::read_to_string(self.root().join(to)).expect("the output");
        (status.code(), said)
    }

    /// The targets that `run --changed HEAD` picks, sorted.
    fn picked(&self, to: Option<&str>) -> Vec<String> {
        let args = [
            "run",
            "--only",
            "tests",
            "--changed",
            "HEAD",
            "--no-cache",
            "--json",
        ];
        let said = match to {
            Some(to) => self.sent(&args, Sent::Out, to).1.into_bytes(),
            None => {
                let out = self.sample.kept_command().args(args).output();
                out.expect("the binary runs").stdout
            }
        };
        let report: Value = serde_json::from_slice(&said).expect("a report");
        let targets = report["targets"].as_array().expect("targets").iter();
        let mut names: Vec<_> = targets
            .map(|target| target["name"].as_str().expect("a name").to_owned())
            .collect();
        names.sort();
        names
    }
}

#[test]
fn a_run_that_writes_its_output_into_the_project_is_answered_the_next_time() {
    for args in [
        &["run", "--only", "tests"][..],
        &["run", "--only", "tests", "--json"],
        &["run"],
    ] {
        for sent in [Sent::Out, Sent::Err, Sent::Both] {
            let project = Project::custom(CUSTOM);
            assert_eq!(
                project.sending(args, sent, "out.txt"),
                1,
                "{args:?} {sent:?}"
            );
            assert_eq!(
                project.sending(args, sent, "out.txt"),
                0,
                "{args:?} {sent:?}"
            );
            if *args == ["run", "--only", "tests"] {
                // It shares its pass with a run whose output goes elsewhere, whichever came first.
                fs::remove_file(project.root().join("out.txt")).expect("removed");
                project.reused("the same files without the output");
                project.write("data/input.txt", "two");
                project.fresh("no pass yet");
                assert_eq!(project.sending(args, sent, "out.txt"), 0, "{sent:?}");
            }
        }
    }
}

#[test]
fn a_rust_target_and_a_folder_that_holds_only_the_output_are_answered_too() {
    for (project, to) in [
        (Project::cargo(CARGO), "out.txt"),
        (Project::cargo(CARGO), "logs/out.txt"),
        (Project::custom(CUSTOM), "logs/out.txt"),
    ] {
        fs::create_dir_all(project.root().join("logs")).expect("a folder");
        assert_eq!(
            project.sending(&["run", "--only", "tests"], Sent::Both, to),
            1,
            "{to}"
        );
        assert_eq!(
            project.sending(&["run", "--only", "tests"], Sent::Both, to),
            0,
            "{to}"
        );
        fs::remove_file(project.root().join(to)).expect("removed");
        project.reused(to);
    }
}

#[test]
fn the_output_of_another_command_and_a_persons_own_file_count() {
    let project = Project::custom(CUSTOM);
    assert_eq!(
        project.sending(&["run", "--only", "tests"], Sent::Both, "out.txt"),
        1
    );
    assert_eq!(
        project.sending(&["run", "--only", "tests"], Sent::Both, "more.txt"),
        1,
        "out.txt is new"
    );
    fs::remove_file(project.root().join("out.txt")).expect("removed");
    assert_eq!(
        project.sending(&["run", "--only", "tests"], Sent::Both, "more.txt"),
        0
    );
    project.write("notes.txt", "a person's own");
    assert_eq!(
        project.sending(&["run", "--only", "tests"], Sent::Both, "more.txt"),
        1,
        "notes.txt is new"
    );
}

/// What a person wrote into the file before can be what a test reads.
#[test]
fn an_output_added_to_a_persons_own_file_counts() {
    let project = Project::custom(CUSTOM);
    project.fresh("no pass yet");
    project.write("notes.txt", "a person's own");
    let notes = File::options()
        .append(true)
        .open(project.root().join("notes.txt"));
    let before = project.ran();
    let (exit, said) = project.sent_to(
        &["run", "--only", "tests"],
        Sent::Both,
        "notes.txt",
        notes.expect("the file"),
    );
    assert_eq!(exit, Some(0), "{said}");
    assert_eq!(project.ran() - before, 1, "{said}");
}

/// A file Git tracks is never left out as the run's own output: its text is an input like any
/// other's. The run that writes into it may store a pass, keyed on the text it found, but its last
/// lines reach the file only after that, so the next run finds other text and runs fresh. Whether a
/// second run into the same file reruns depends on when fastgate's own lines land, so no test
/// relies on it.
#[test]
fn an_output_that_git_tracks_counts() {
    let project = Project::custom(CUSTOM);
    project.write("out.txt", "committed");
    commit(project.root(), "a file that Git tracks");
    assert_eq!(
        project.sending(&["run", "--only", "tests"], Sent::Both, "out.txt"),
        1
    );
    let report = project.fresh_once("out.txt holds the last run's output");
    assert_moved(&report, CHECK, "files");
    assert_eq!(project.picked(Some("out.txt")), [CHECK]);
}

#[test]
fn a_run_over_a_change_picks_the_same_targets_wherever_its_output_goes() {
    let checks = |paths: &str| CUSTOM.replace("'**'", paths);
    let project = Project::custom_with(&[
        ("boundaries/data.yaml", &checks("'data/**'")),
        ("boundaries/other.yaml", &checks("'other/**', out.txt")),
    ]);
    assert_eq!(project.picked(None), Vec::<String>::new());
    assert_eq!(project.picked(Some("out.txt")), Vec::<String>::new());
    project.write("data/input.txt", "two");
    assert_eq!(project.picked(Some("out.txt")), ["data.unit"]);
    assert_eq!(
        project.picked(None),
        ["data.unit", "other.unit"],
        "out.txt is now another command's"
    );
}

/// The test sees neither the file nor a name that fastgate hands its own processes.
#[test]
fn no_test_is_told_of_the_file() {
    let project = Project::custom(CUSTOM);
    let seen = "env | cut -d= -f1 | sort > 'GIT/names'\n";
    project.write("note", &format!("{NOTE}{seen}"));
    commit(project.root(), "note the names");
    let names = || fs::read_to_string(project.git.join("names")).expect("the names");
    project.fresh("no file");
    let plain = names();
    project.write("data/input.txt", "two");
    assert_eq!(
        project.sending(&["run", "--only", "tests", "--json"], Sent::Out, "out.txt"),
        1
    );
    assert_eq!(names(), plain);
}
