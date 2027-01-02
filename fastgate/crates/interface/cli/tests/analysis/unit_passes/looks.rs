//! How often a command compares the checkout with Git, that no edit slips between two looks, and
//! that the commands of a new checkout share one refreshed copy of its index.

use super::Project;
use crate::analysis::gate::worker::{edit_at, git_calls, recording_git};
use crate::common::{commit, document, git, stdout};
use fastgate_base::fs::inspect::Identity;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The project with a Git that writes down its calls, and the folder that it writes them in.
fn recorded() -> (Project, tempfile::TempDir) {
    let mut project = Project::new();
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    project.env.push(("PATH", path.into()));
    (project, calls)
}

/// Which of the calls so far ended a look: the second of its two comparisons.
fn looks(calls: &Path) -> Vec<usize> {
    let ends = |call: &String| call.contains(" diff ") && !call.contains(" --cached ");
    let calls = git_calls(calls);
    let numbered = calls.iter().zip(1..);
    numbered
        .filter(|(call, _)| ends(call))
        .map(|(_, nth)| nth)
        .collect()
}

/// A type check compares the checkout with Git before it asks for its turn, and its worker does so
/// once more. What the tool read is looked at by itself. A stored pass needs no worker.
#[test]
fn a_check_looks_twice_and_one_that_a_pass_answers_once() {
    let (project, calls) = recorded();
    let counts = [
        &["run", "ts", "--json"][..],
        &["run", "--only", "types", "--delta", "HEAD", "--json"],
    ]
    .map(|words| {
        project.write("web/a.ts", &format!("// {}\n", words.len()));
        [(); 2].map(|()| {
            let _ = fs::remove_file(calls.path().join("git.calls"));
            let (doc, exit) = document(&project.run(&words));
            assert_eq!(exit, 0, "{doc}");
            looks(calls.path()).len()
        })
    });
    assert_eq!(counts, [[2, 1], [2, 1]]);
}

/// The edits come right after each look that Git still has a call behind.
#[test]
fn an_edit_of_the_source_after_any_look_of_a_check_is_never_green() {
    let (project, calls) = recorded();
    let fails = "if grep -qs broken a.ts || [ -e ../.git/fail ];";
    let tsc = super::TSC.replace("if [ -e ../.git/fail ];", fails);
    project.write("web/tsc", &tsc);
    commit(project.root(), "a check that reads its source");
    for passed in [false, true] {
        let begin = || {
            let text = format!("export const at = {}\n", project.checks("ts"));
            project.write("web/a.ts", &text);
            if passed {
                let (doc, exit) = project.check("ts");
                assert_eq!(exit, 0, "{doc}");
            }
            let _ = fs::remove_file(calls.path().join("git.calls"));
        };
        begin();
        let (doc, exit) = project.check("ts");
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["targets"][0]["reused"].is_null(), !passed, "{doc}");
        let last = git_calls(calls.path()).len();
        let moments = looks(calls.path()).into_iter().filter(|nth| *nth < last);
        for nth in moments {
            begin();
            edit_at(calls.path(), nth + 1, "echo broken > web/a.ts");
            let (doc, exit) = project.check("ts");
            let now = fs::read_to_string(project.root().join("web/a.ts"));
            assert_eq!(now.unwrap(), "broken\n", "call {nth}");
            assert_ne!(
                exit, 0,
                "passed {passed}, after call {nth} of {last}: {doc}"
            );
        }
    }
}

fn set_time(file: &Path, time: SystemTime) {
    let file = File::options().write(true).open(file).unwrap();
    file.set_modified(time).unwrap();
}

/// A checkout whose files Git wrote in the second in which it wrote the index.
struct Fresh {
    project: Project,
    index: PathBuf,
    written: SystemTime,
}

impl Fresh {
    fn new() -> Self {
        let project = Project::new();
        let root = project.root();
        let written = SystemTime::now() - Duration::from_secs(10);
        for at in 0..200 {
            let name = format!("many/{at}.txt");
            project.write(&name, "one\n");
            set_time(&root.join(name), written);
        }
        git(root, &["add", "many"]);
        git(root, &["commit", "-qm", "many files"]);
        git(root, &["config", "core.trustctime", "false"]);
        let index = root.join(".git/index");
        set_time(&index, written);
        // No program can set the change times of the files, and they count too.
        std::thread::sleep(Duration::from_secs(3));
        // The command that makes the home has nowhere to keep a copy yet.
        let (doc, exit) = project.check("ts");
        assert_eq!(exit, 0, "{doc}");
        Self {
            project,
            index,
            written,
        }
    }

    fn passes(&self, words: &[&str]) -> String {
        let out = self.project.run(words);
        assert!(out.status.success(), "{words:?}: {out:?}");
        stdout(&out)
    }

    /// The copies that the home keeps.
    fn kept(&self) -> Vec<PathBuf> {
        let cache = self.project.sample.home.path().join("fastgate/cache");
        let projects = fs::read_dir(cache).unwrap();
        let folders = projects.map(|project| project.unwrap().path().join("index"));
        let files = folders.flat_map(|folder| fs::read_dir(folder).into_iter().flatten());
        files.map(|file| file.unwrap().path()).collect()
    }

    fn remove(&self) {
        for file in self.kept() {
            fs::remove_file(file).unwrap();
        }
    }
}

#[test]
fn every_command_in_a_new_checkout_shares_one_refreshed_index() {
    let new = Fresh::new();
    let own = Identity::of_plain_file(&new.index);
    for words in [
        &["run", "ts"][..],
        &["run", "--changed", "HEAD"],
        &["run", "--delta", "HEAD"],
        &["run"],
        &["plan", "--changed", "HEAD"],
    ] {
        new.remove();
        let copies = [(); 2].map(|()| {
            new.passes(words);
            let kept = new.kept();
            assert_eq!(kept.len(), 1, "{words:?}: {kept:?}");
            Identity::of_plain_file(&kept[0])
        });
        assert_eq!(copies[0], copies[1], "{words:?} wrote again");
    }
    // An edit with the time of the checkout tells who read the files again. `status` takes the
    // copy, and writes none.
    new.project.write("many/7.txt", "two\n");
    set_time(&new.project.root().join("many/7.txt"), new.written);
    let names_it = || new.passes(&["status", "--json"]).contains("many/7.txt");
    assert!(!names_it(), "`status` read every file again");
    new.remove();
    assert!(names_it());
    assert!(new.kept().is_empty(), "`status` wrote a copy");
    let now = Identity::of_plain_file(&new.index);
    assert_eq!(now, own, "the checkout's index was written");
}

#[test]
fn a_project_that_is_removed_takes_its_copy_along() {
    let new = Fresh::new();
    new.passes(&["plan", "--changed", "HEAD"]);
    assert_eq!(new.kept().len(), 1);
    let listed: serde_json::Value =
        serde_json::from_str(&new.passes(&["projects", "--json"])).unwrap();
    let name = listed["projects"][0]["project"].as_str().unwrap();
    new.passes(&["projects", "remove", name, "--apply"]);
    assert_eq!(new.kept(), Vec::<PathBuf>::new());
}
