//! A run that looked for no pass and was gone before it could say how a target ended. What outlives
//! it ends the pass over the same files. A target that never started keeps its own.

use super::whole::{NOTE, Project};
use crate::common::interrupt::{interrupt_when, kills_fastgate};
use crate::common::{commit, document, target};
use serde_json::Value;
use std::fs;
use std::path::Path;

const MACHINE: &str = "[machine]\ncpu = '4'\nmemory = '2GiB'\n";
const PROGRAM: &str = env!("CARGO_BIN_EXE_fastgate");
/// What gives the command after it a lease, under which a run has no worker of its own.
const LEASED: &str = "queue exec --edit --threads 1 --memory 256MiB --";

fn project(machine: &str, targets: &str) -> Project {
    let mut project = Project::command(&format!("{machine}{targets}"));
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
        format!("[target.{name}]\nrunner = 'command'\ncommand = ['sh', 'note']\nparallel = false\n")
    };
    let beside = "[target.b]\nrunner = 'command'\ncommand = ['true']\nparallel = false\n";
    let project = project(MACHINE, &format!("{}{beside}", target("t")));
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

/// A script can go on after a run that was killed, and end well.
#[test]
fn a_target_whose_run_was_killed_under_a_lease_ends_its_pass() {
    let target = "[target.t]\nrunner = 'command'\ncommand = ['sh', 'note']\nparallel = false\n";
    let project = project(MACHINE, target);
    let leased = |after: &str| {
        let run = format!("'{PROGRAM}' run --no-cache t{after}");
        let mut command = project.sample.kept_command();
        command.envs(project.capacity).args(LEASED.split(' '));
        let out = command.args(["sh", "-c", &run]).output();
        out.expect("the binary runs")
    };
    for (after, exit) in [("", 1), ("; true", 0)] {
        project.write("data/input.txt", &format!("before {after:?}"));
        project.fresh_once("before the kill");
        project.write(".git/kills", "1");
        let out = leased(after);
        assert_eq!(out.status.code(), Some(exit), "{after:?}: {out:?}");
        fs::remove_file(project.git.join("kills")).expect("removed");
        project.fresh_once(&format!("the run before {after:?} was killed"));
    }
    let before = project.ran();
    let out = leased("");
    assert_eq!((out.status.code(), project.ran()), (Some(0), before + 1));
    project.reused("a green run says nothing against the pass");
}

/// The gate's own worker holds every rung, and the run of each rung has one of its own below it.
#[test]
fn a_target_whose_gate_lost_a_worker_ends_its_pass() {
    let unit = |name: &str, rung: &str, words: &str| {
        format!(
            "[target.{name}]\nrunner = 'command'\nrung = '{rung}'\ncommand = [{words}]\nparallel = false\n"
        )
    };
    let targets = [
        unit("t", "lint", "'sh', 'note'"),
        unit("types", "typecheck", "'true'"),
        unit("b", "test", "'true'"),
    ];
    let project = project(MACHINE, &targets.concat());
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
    let first = "[target.t]\nrunner = 'command'\ncommand = ['sh', 'note']\nparallel = false\n\
                 [target.first]\nrunner = 'command'\nparallel = false\n\
                 command = ['sh', '-c', 'sh ./kills; sleep 1']\n";
    let project = project("[machine]\ncpu = '1'\nmemory = '2GiB'\n", first);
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

const FRESH: &str = "run --json --no-cache --no-fail-fast t";

/// A target of two files. While the folder `GIT/red` is there, the file that comes first is red and
/// the other one waits. With one thread, that one starts only once the first is known to be red.
fn two_cases() -> Project {
    let target = "[target.t]\nrunner = 'command'\nparallel = false\n\
                  per-file = { files = ['cases/*.txt'], command = ['sh', 'case', '{file}'] }\n";
    let project = project(MACHINE, target);
    let case = "case $1 in *1.txt) echo run >> 'GIT/ran';; esac\n[ -e 'GIT/red' ] || exit 0\n\
                ! mkdir 'GIT/red/first' || exit 1\ntouch 'GIT/red/ready'\nsleep 600\n";
    project.write("case", case);
    project.write("cases/1.txt", "one");
    project.write("cases/2.txt", "two");
    commit(project.root(), "two cases");
    project
}

#[test]
fn a_run_stopped_while_a_case_is_red_ends_the_pass() {
    let project = two_cases();
    let shadow = "run --json --cache-shadow --no-fail-fast t";
    let leased = format!("{LEASED} {PROGRAM} {FRESH}");
    for words in [shadow, FRESH, &leased] {
        project.write("data/input.txt", words);
        project.fresh_once("before the stop");
        fs::create_dir(project.git.join("red")).expect("a folder");
        let mut command = project.sample.kept_command();
        command.envs(project.capacity).args(words.split(' '));
        let out = interrupt_when(&mut command, || project.git.join("red/ready").is_file());
        assert_eq!(out.status.code(), Some(130), "{out:?}");
        fs::remove_dir_all(project.git.join("red")).expect("removed");
        project.fresh_once(&format!("a case was red when {words} was stopped"));
    }
}

/// A person sees the red case at once, and by then nothing may answer for it any more. That holds
/// for a run that asks for no pass too.
#[test]
fn a_red_case_is_in_the_run_graph_while_its_target_still_runs() {
    let words = "run --json --no-fail-fast t";
    for words in [words, FRESH] {
        red_while_it_runs(words);
    }
}

fn red_while_it_runs(words: &str) {
    let project = two_cases();
    project.fresh_once("the graph is made");
    let case = "if mkdir 'GIT/first'; then touch 'GIT/began'\n\
                while [ ! -e 'GIT/go' ]; do sleep 0.05; done; exit 1; fi\n\
                touch 'GIT/ready'\nsleep 60\n";
    project.write("case", case);
    let graph = || {
        let list = |folder: &Path| fs::read_dir(folder).expect("listed");
        let graphs = project.sample.home.path().join("fastgate/run-graphs");
        let graph = list(&graphs).next().expect("a graph").expect("read");
        let files = list(&graph.path()).map(|file| file.expect("read").path());
        let logs = files.filter(|file| file.extension().is_some_and(|end| end == "log"));
        logs.map(|log| fs::read(log).expect("a log"))
            .collect::<Vec<_>>()
    };
    let is_there = |name: &str| project.git.join(name).is_file();
    let (mut began, mut red) = (None, None);
    let mut command = project.sample.kept_command();
    command.envs(project.capacity);
    command.args(words.split(' '));
    let out = interrupt_when(&mut command, || {
        if began.is_none() && is_there("began") {
            began = Some(graph());
            project.write(".git/go", "");
        }
        if is_there("ready") {
            red = Some(graph());
        }
        red.is_some()
    });
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    assert!(
        began.is_some() && began != red,
        "{words}: only the start is there"
    );
}

/// A script under a lease can stop a run of its own, as `timeout` does, and start the next one.
#[test]
fn a_run_stopped_by_the_script_around_it_answers_for_itself() {
    let project = two_cases();
    let git = project.git.display();
    let script = format!(
        "'{PROGRAM}' {FRESH} > /dev/null & run=$!\n\
         while [ ! -e '{git}/red/ready' ]; do sleep 0.05; done\nkill $run; wait $run\n\
         rm -r '{git}/red'\n'{PROGRAM}' run --json t > '{git}/report'\n"
    );
    for red in [true, false] {
        project.write("data/input.txt", &format!("{red}"));
        project.fresh_once("before the stop");
        // No case is red when the folder that the first one makes is there.
        let folder = if red { "red" } else { "red/first" };
        fs::create_dir_all(project.git.join(folder)).expect("a folder");
        let mut command = project.sample.kept_command();
        command.envs(project.capacity).args(LEASED.split(' '));
        let out = command.args(["sh", "-c", &script]).output();
        let out = out.expect("the binary runs");
        assert!(out.status.success(), "{out:?}");
        let report = fs::read(project.git.join("report")).expect("the next run's report");
        let report: Value = serde_json::from_slice(&report).expect("JSON");
        let reused = &target(&report, "t")["reused"];
        assert_eq!(reused.is_null(), red, "{report}");
    }
}

/// The user stops the command that holds the lease. A run that was killed before that says as much
/// against its target as one that nobody stopped.
#[test]
fn a_run_that_was_killed_before_its_lease_was_stopped_ends_its_pass() {
    let project = two_cases();
    let git = project.git.display();
    let killed = format!(
        "'{PROGRAM}' {FRESH} & run=$!\n\
         while [ ! -e '{git}/red/ready' ]; do sleep 0.05; done\nkill -9 $run; wait $run\n\
         touch '{git}/red/gone'\nsleep 600\n"
    );
    let alive = format!("'{PROGRAM}' {FRESH}");
    for (script, until, ends) in [(&killed, "red/gone", true), (&alive, "red/ready", false)] {
        project.write("data/input.txt", until);
        project.fresh_once("before the stop");
        // No case is red when the folder that the first one makes is there.
        fs::create_dir_all(project.git.join("red/first")).expect("a folder");
        let mut command = project.sample.kept_command();
        command.envs(project.capacity).args(LEASED.split(' '));
        command.args(["sh", "-c", script]);
        let out = interrupt_when(&mut command, || project.git.join(until).is_file());
        assert_eq!(out.status.code(), Some(130), "{out:?}");
        fs::remove_dir_all(project.git.join("red")).expect("removed");
        match ends {
            true => _ = project.fresh_once("the run was killed first"),
            false => _ = project.reused("only the user stopped the run"),
        }
    }
}
