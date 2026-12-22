//! A run that looked for no pass and was gone before it could say how a target ended. What outlives
//! it ends the pass over the same files. A target that never started keeps its own.

use super::whole::{NOTE, Project};
use crate::common::interrupt::{interrupt_when, kills_fastgate};
use crate::common::{commit, document};
use std::fs;

const SHARE: &str = "[share]\ncpu = '4'\nmemory = '2GiB'\n";

fn project(share: &str, targets: &str) -> Project {
    let mut project = Project::command(&format!("{share}{targets}"));
    project.capacity = Some(crate::common::FIXED_QUEUE);
    let kills = kills_fastgate("$(cat 'GIT/kills')");
    project.write("kills", &format!("[ -e 'GIT/kills' ] || exit 0\n{kills}"));
    project.write("note", &format!("{NOTE}sh ./kills\n"));
    commit(project.root(), "a test that can kill its run");
    project
}

/// Runs `words` with `--no-cache` while the test kills the process `nth` above it.
#[track_caller]
fn killed(project: &Project, words: &[&str], nth: &str) {
    project.write(".git/kills", nth);
    let mut command = project.sample.kept_command();
    command.envs(project.capacity);
    let out = command.args(words).args(["--json", "--no-cache"]);
    let (report, exit) = document(&out.output().expect("the binary runs"));
    assert_eq!(exit, 3, "{words:?}, {nth}: {report}");
    fs::remove_file(project.git.join("kills")).expect("removed");
}

#[test]
fn a_target_whose_worker_was_killed_ends_its_pass() {
    let target = |name: &str| {
        format!("[target.{name}]\nrunner = 'command'\ncommand = ['sh', 'note']\nthreads = 1\n")
    };
    let beside = "[target.b]\nrunner = 'command'\ncommand = ['true']\nthreads = 1\n";
    let project = project(SHARE, &format!("{}{beside}", target("t")));
    // Alone, the run's worker runs the target itself. Beside another one, a worker below it does.
    let ways = [(&["t"][..], "1"), (&["t", "b"], "1"), (&["t", "b"], "2")];
    let text = |(targets, nth): (&[&str], &str)| format!("{targets:?} {nth}");
    for (targets, nth) in ways {
        project.write("data/input.txt", &text((targets, nth)));
        project.fresh_once("before the kill");
        killed(&project, &[&["run"], targets].concat(), nth);
        project.fresh_once(&format!("number {nth} was killed under {targets:?}"));
    }
    project.write("data/input.txt", &text(ways[0]));
    project.reused("no other kill was over this text");
}

/// The gate's own worker holds every rung, and the run of each rung has one of its own below it.
#[test]
fn a_target_whose_gate_lost_a_worker_ends_its_pass() {
    let unit = |name: &str, rung: &str, words: &str| {
        format!(
            "[target.{name}]\nrunner = 'command'\nrung = '{rung}'\ncommand = [{words}]\nthreads = 1\n"
        )
    };
    let targets = [
        unit("t", "lint", "'sh', 'note'"),
        unit("types", "typecheck", "'true'"),
        unit("b", "test", "'true'"),
    ];
    let project = project(SHARE, &targets.concat());
    for nth in ["1", "2"] {
        project.write("data/input.txt", nth);
        project.fresh_once("before the kill");
        let before = project.ran();
        killed(&project, &["gate", "--all"], nth);
        assert_eq!(project.ran(), before + 1, "the gate started the target");
        project.fresh_once(&format!("number {nth} was killed under a gate"));
    }
}

#[test]
fn a_target_that_a_killed_run_never_started_keeps_its_pass() {
    let first = "[target.t]\nrunner = 'command'\ncommand = ['sh', 'note']\nthreads = 1\n\
                 [target.first]\nrunner = 'command'\nthreads = 1\n\
                 command = ['sh', '-c', 'sh ./kills; sleep 1']\n";
    let project = project("[share]\ncpu = '1'\nmemory = '2GiB'\n", first);
    project.fresh_once("before the kill");
    // The run starts the target first that took longest before.
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).args(["run", "first"]);
    assert!(command.status().expect("the binary runs").success());
    let before = project.ran();
    killed(&project, &["run", "first", "t"], "2");
    assert_eq!(project.ran(), before, "one thread runs `first` alone");
    project.reused("only the other target ran");
}

/// With one thread, the second file starts only once the first one is known to be red.
#[test]
fn a_run_stopped_while_a_case_is_red_ends_the_pass() {
    let target = "[target.t]\nrunner = 'command'\nthreads = 1\n\
                  per-file = { files = ['cases/*.txt'], command = ['sh', 'case', '{file}'] }\n";
    let project = project(SHARE, target);
    // Whichever file is first makes the folder.
    let case = "case $1 in *1.txt) echo run >> 'GIT/ran';; esac\n[ -e 'GIT/red' ] || exit 0\n\
                ! mkdir 'GIT/red/first' || exit 1\ntouch 'GIT/red/ready'\nsleep 60\n";
    project.write("case", case);
    project.write("cases/1.txt", "one");
    project.write("cases/2.txt", "two");
    commit(project.root(), "two cases");
    for way in ["--cache-shadow", "--no-cache"] {
        project.write("data/input.txt", way);
        project.fresh_once("before the stop");
        fs::create_dir(project.git.join("red")).expect("a folder");
        let mut command = project.sample.kept_command();
        command.envs(project.capacity);
        command.args(["run", "--json", way, "--no-fail-fast", "t"]);
        let out = interrupt_when(&mut command, || project.git.join("red/ready").is_file());
        assert_eq!(out.status.code(), Some(130), "{out:?}");
        fs::remove_dir_all(project.git.join("red")).expect("removed");
        project.fresh_once(&format!("a case was red when {way} was stopped"));
    }
}
