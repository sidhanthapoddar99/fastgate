//! A failure that a run saw and that no mark tells of: the run was killed, it goes on, or nothing can
//! be written. The older pass over the same files must not answer then, and must answer again once
//! nothing speaks against it.

mod steps;

use super::whole::Project;
use crate::common::interrupt::{kill_every_fastgate, kills_fastgate};
use crate::common::{commit, document, target};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::Value;
use std::fs;
use std::os::unix::{fs::PermissionsExt, process::ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

/// A target of three files with one thread. While the folder `GIT/other` is there, the first case that
/// starts waits for the file `go` in it and ends with the exit code that this file says. The case
/// after it, which starts once that end is known, makes `going` and waits for `enough`. Then it kills
/// the worker of its run while `dies` is there. Every other one is green.
const TARGET: &str = "[machine]\ncpu = '4'\nmemory = '2GiB'\n\
                      [boundary.lane]\npaths = ['case', 'cases/**', 'data/**']\n\
                      [boundary.other]\npaths = ['other/**']\n\
                      [target.t]\nboundary = 'lane'\nrunner = 'command'\nthreads = 1\n\
                      per-file = { files = ['cases/*.txt'], command = ['sh', 'case', '{file}'] }\n";
const CASE: &str = "case $1 in *1.txt) echo run >> 'GIT/ran';; esac\n\
                    cat data/dist/built.txt > /dev/null\n\
                    cd 'GIT/other' 2> /dev/null || exit 0\n\
                    if mkdir first 2> /dev/null; then\n\
                    while [ ! -e go ]; do sleep 0.05; done\nexit $(cat go)\nfi\n\
                    [ -e go ] && mkdir second 2> /dev/null || exit 0\n\
                    touch going\nwhile [ ! -e enough ]; do sleep 0.05; done\n\
                    [ ! -e dies ] || sh 'GIT/kills'\n";
/// Two of the three cases, so the run says nothing at its start of a pass of the whole target.
const SOME: &str = "run --json --no-fail-fast t --filter 1.txt --filter 2.txt";

fn project() -> Project {
    let mut project = Project::command(TARGET);
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.write("case", CASE);
    project.write(".git/kills", &kills_fastgate("1"));
    project.write(".gitignore", "/data/dist/\n");
    project.write("data/dist/built.txt", "one");
    project.write("other/code.txt", "code");
    for case in ["1", "2", "3"] {
        project.write(&format!("cases/{case}.txt"), case);
    }
    commit(project.root(), "three cases");
    project
}

/// A run of some cases that began before a green run of the whole target over the same files, so it
/// found no pass and the store has one now. `exit` is the end of its first case, and `meanwhile`, which
/// gets the process of the run, comes after that end is known and before the run comes to its own.
fn beside_a_pass(project: &Project, exit: u8, meanwhile: impl FnOnce(&Child)) -> Output {
    run_beside_a_pass(project, SOME, exit, meanwhile)
}

/// The same for the run that `words` ask for.
fn run_beside_a_pass(
    project: &Project,
    words: &str,
    exit: u8,
    meanwhile: impl FnOnce(&Child),
) -> Output {
    let other = project.git.join("other");
    fs::create_dir(&other).expect("a folder");
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).args(words.split(' '));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("the binary starts");
    until(|| other.join("first").is_dir());
    project.fresh_once("the other run is under way");
    fs::write(other.join("go"), exit.to_string()).expect("written");
    let mut gone = false;
    until(|| {
        gone = child.try_wait().expect("a state").is_some();
        gone || other.join("going").is_file()
    });
    if gone {
        panic!("{words} ended too soon: {:?}", child.wait_with_output());
    }
    meanwhile(&child);
    fs::write(other.join("enough"), "").expect("written");
    let out = child.wait_with_output().expect("it ends");
    fs::remove_dir_all(&other).expect("removed");
    out
}

#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_mins(2);
    while !ready() {
        assert!(Instant::now() < end, "the other run did not come that far");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The folder of the project's passes.
fn store(project: &Project) -> PathBuf {
    let cache = project.sample.home.path().join("fastgate/cache");
    let first = fs::read_dir(cache).expect("a cache").next();
    let passes = first.expect("a project").expect("an entry").path();
    let store = passes.join("results/ordinary-v2");
    assert!(store.is_dir(), "{store:?}");
    store
}

/// The folder of the passes, and what is in it, that takes no new file until this is dropped.
struct Shut(Vec<PathBuf>);

impl Shut {
    fn new(project: &Project, names: &[&str]) -> Self {
        let store = store(project);
        let shut = Self(names.iter().map(|name| store.join(name)).collect());
        shut.set(0o500);
        shut
    }

    fn set(&self, mode: u32) {
        for folder in &self.0 {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).expect("set");
        }
    }
}

impl Drop for Shut {
    fn drop(&mut self) {
        self.set(0o700);
    }
}

fn warned(report: &Value) -> usize {
    let said = report["diagnostics"].as_array().expect("a list").iter();
    said.filter(|said| said["code"] == "FG6047").count()
}

/// Its test program can go on after it.
#[test]
fn a_run_that_is_killed_whole_after_a_failure_ends_the_pass_over_its_files() {
    let project = project();
    let out = beside_a_pass(&project, 1, |_| {
        kill_every_fastgate(&project.sample);
        project.fresh_once("a case was red when the run was killed");
    });
    assert_eq!(out.status.signal(), Some(9), "{out:?}");
    project.reused("a pass from after it");
}

#[test]
fn a_failure_that_a_run_told_ends_the_pass_while_the_run_goes_on() {
    let project = project();
    let out = beside_a_pass(&project, 1, |_| {
        project.fresh_once("the other run saw a red case");
    });
    assert_eq!(document(&out).1, 1, "{out:?}");
    project.fresh_once("the other run ended after that");
}

/// Such a run looks for no pass, so it has no block. Whoever reads of the red case can start the next
/// run at once, and nothing is left of this one when it is killed.
#[test]
fn a_failure_that_a_fresh_run_told_ends_the_pass_while_the_run_goes_on_and_when_it_is_killed() {
    let project = project();
    let some = SOME.replacen("t --filter", "--no-cache t --filter", 1);
    for words in ["run --json --no-fail-fast --no-cache t", &some] {
        for killed in [false, true] {
            project.write("data/input.txt", &format!("{words} {killed}"));
            let out = run_beside_a_pass(&project, words, 1, |_| match killed {
                true => kill_every_fastgate(&project.sample),
                false => drop(project.fresh_once("the other run told a red case")),
            });
            assert_eq!(out.status.signal().is_some(), killed, "{words}: {out:?}");
            project.fresh_once(&format!("{words} ended, killed: {killed}"));
        }
    }
}

/// The process that outlives the worker knows of no target that was looked up. The run found no pass
/// for all cases, so its start ended none: there is one of some cases alone, or one that rests on an
/// ignored file which was another one at that moment.
#[test]
fn a_worker_that_is_lost_after_a_failure_leaves_no_pass_that_its_run_did_not_find() {
    let project = project();
    // How often the first case ran.
    let run = |words: &str, exit: i32| {
        let before = project.ran();
        let mut command = project.sample.kept_command();
        command.envs(project.capacity).args(words.split(' '));
        let (report, ended) = document(&command.output().expect("the binary runs"));
        assert_eq!(ended, exit, "{words}: {report}");
        project.ran() - before
    };
    let lost = || {
        let other = project.git.join("other");
        fs::create_dir(&other).expect("a folder");
        for (name, text) in [("go", "1"), ("enough", ""), ("dies", "")] {
            fs::write(other.join(name), text).expect("written");
        }
        run("run --json --no-fail-fast t", 3);
        assert!(other.join("going").is_file(), "a case was red before");
        fs::remove_dir_all(&other).expect("removed");
    };
    let some = "run --json t --filter 1.txt";
    assert_eq!([run(some, 0), run(some, 0)], [1, 0]);
    lost();
    assert_eq!(run(some, 0), 1, "the pass of one case answered");

    project.write("data/input.txt", "for all cases");
    project.fresh_once("the ignored file is the first one");
    project.write("data/dist/built.txt", "two");
    lost();
    project.write("data/dist/built.txt", "one");
    project.fresh_once("the ignored file is the first one again");
}

/// A run that goes on with no failure takes no reuse from the others, and leaves nothing behind.
#[test]
fn a_run_without_a_failure_says_nothing_against_a_pass_over_its_files() {
    let project = project();
    let out = beside_a_pass(&project, 0, |_| {
        project.reused("the other run is under way");
    });
    assert_eq!(document(&out).1, 0, "{out:?}");
    project.reused("the other run was green");
}

/// Only a failure says something against the files. A stop alone does not.
#[test]
fn a_run_that_the_user_stopped_ends_the_pass_over_its_files_only_after_a_failure() {
    let project = project();
    for (exit, case) in [(0, "green"), (1, "red")] {
        project.write("data/input.txt", case);
        let out = beside_a_pass(&project, exit, |run| {
            kill_process(Pid::from_child(run), Signal::INT).expect("it is told to stop");
            let stat = format!("/proc/{}/stat", run.id());
            until(|| {
                fs::read_to_string(&stat)
                    .expect("not reaped")
                    .contains(") Z ")
            });
        });
        assert_eq!(out.status.code(), Some(130), "{case}: {out:?}");
        match exit {
            0 => project.reused("no case was red"),
            _ => project.fresh_once("a case was red before the stop"),
        };
    }
}

#[test]
fn a_failure_that_cannot_be_written_down_ends_the_pass_all_the_same() {
    let project = project();
    // No mark, then also no pass that can be deleted and no marker in the place of one.
    for names in [&["marks"][..], &["marks", ""]] {
        project.write("data/input.txt", &format!("{names:?}"));
        let mut shut = None;
        let out = beside_a_pass(&project, 1, |_| shut = Some(Shut::new(&project, names)));
        let (report, exit) = document(&out);
        assert_eq!(exit, 1, "{report}");
        assert_eq!(warned(&report), 0, "the block ends it: {report}");
        project.fresh(&format!("{names:?} took no file"));
        drop(shut);
        project.fresh("the first run that can write it down");
        project.reused("a pass from after it");
    }
}

/// Nothing can be deleted either, so the older pass stays. The run says so once, and its note stays for
/// whatever ends after it.
#[test]
fn a_fresh_run_whose_failure_ended_no_pass_leaves_its_note() {
    let project = project();
    let notes = || {
        let logs = project.sample.home.path().join("fastgate/logs");
        let logs = fs::read_dir(logs).expect("logs").flatten();
        let notes = logs.filter_map(|project| fs::read_dir(project.path().join("open-ends")).ok());
        notes.flatten().count()
    };
    project.fresh_once("before the failure");
    for shut in [&[][..], &["marks", "blocks", ""]] {
        let other = project.git.join("other");
        fs::create_dir(&other).expect("a folder");
        for (name, text) in [("go", "1"), ("enough", "")] {
            fs::write(other.join(name), text).expect("written");
        }
        let shut = Shut::new(&project, shut);
        let mut command = project.sample.kept_command();
        command.envs(project.capacity);
        let out = command.args("run --json --no-cache t".split(' ')).output();
        let (report, exit) = document(&out.expect("the binary runs"));
        assert_eq!(exit, 1, "{report}");
        let kept = usize::from(!shut.0.is_empty());
        assert_eq!((warned(&report), notes()), (kept, kept), "{report}");
        fs::remove_dir_all(&other).expect("removed");
    }
}

#[test]
fn a_store_that_takes_no_new_file_answers_nothing_and_a_run_says_so_once() {
    let project = project();
    project.fresh_once("before the store was shut");
    {
        let _shut = Shut::new(&project, &["marks", "blocks", ""]);
        let report = project.fresh("the store takes no block");
        assert!(target(&report, "t")["reused"].is_null());
        assert_eq!(warned(&report), 1, "{report}");
    }
    project.reused("no failure came between");
}
