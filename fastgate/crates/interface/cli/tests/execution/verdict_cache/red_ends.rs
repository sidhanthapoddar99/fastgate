//! A target that was started and did not end green ends its stored pass over the same files,
//! whatever kept the run from a plain failure and whether or not the run had looked for the pass.
//! A run that looked for none and showed no failure takes nothing away.

use super::whole::{COMMAND, NOTE, Project};
use crate::common::interrupt::interrupt_when;
use crate::common::{commit, document};
use serde_json::Value;
use std::fs;

/// Each line does what it says while `.git` holds the file it names.
const ENDS: &str = "if [ -e 'GIT/left' ]; then sleep 60 </dev/null >/dev/null 2>&1 & fi\n\
                    if [ -e 'GIT/slow' ]; then sleep 60; fi\n\
                    if [ -e 'GIT/writes' ]; then echo x > data/input.txt; exit 1; fi\n\
                    [ ! -e 'GIT/fail' ]\n";

/// A run that checks the stored pass, and one that looks for none.
const WAYS: [&str; 2] = ["--cache-shadow", "--no-cache"];

fn project(config: &str) -> Project {
    let project = Project::command(config);
    project.write("note", &format!("{NOTE}{ENDS}"));
    commit(project.root(), "a test that can end in many ways");
    project
}

/// The report of `fastgate run` with `args`, which ends with `exit` while `.git` holds `marks`.
#[track_caller]
fn run(project: &Project, args: &[&str], marks: &[&str], exit: i32) -> Value {
    for name in marks {
        project.write(&format!(".git/{name}"), "");
    }
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).args(["run", "--json"]);
    let out = command.args(args).output().expect("the binary runs");
    for name in marks {
        fs::remove_file(project.git.join(name)).expect("removed");
    }
    let (report, ended) = document(&out);
    assert_eq!(ended, exit, "{args:?}, {marks:?}: {report}");
    report
}

#[test]
fn a_target_that_leaves_a_process_running_ends_its_pass_with_or_without_a_failed_case() {
    let mut project = project(COMMAND);
    // Every run here gives up on a leftover soon. The variable is part of the pass's key.
    project.capacity = Some(("FG_TEST_SHORT_RETIREMENT", "1"));
    for way in WAYS {
        for marks in [&["left"][..], &["left", "fail"]] {
            project.write("data/input.txt", &format!("{way} {marks:?}"));
            project.fresh_once("before the run that goes wrong");
            let report = run(&project, &[way, "t"], marks, 3);
            assert!(report.to_string().contains("left running"), "{report}");
            project.fresh_once(&format!("{way} went wrong with {marks:?}"));
        }
    }
}

/// The machine is said to be over-full, so the run does not judge the time and has no failed case.
#[test]
fn a_target_that_ran_into_its_time_cap_unjudged_ends_its_pass() {
    let mut project = project(&format!("{COMMAND}budget = '2s'\n"));
    project.capacity = Some(("FG_TEST_LOAD_PER_CPU", "2"));
    for way in WAYS {
        project.write("data/input.txt", way);
        project.fresh_once("before the slow run");
        run(&project, &[way, "t"], &["slow"], 3);
        project.fresh_once(&format!("{way} reached the cap"));
    }
}

/// The files as they were have a pass, and a run that looked for none does not know them any more
/// once its test has written one of them.
#[test]
fn a_failure_that_writes_an_input_ends_the_pass_of_the_files_as_they_were() {
    let project = project(COMMAND);
    for way in WAYS {
        project.write("data/input.txt", way);
        project.fresh_once("before the failure");
        run(&project, &[way, "t"], &["writes"], 1);
        project.write("data/input.txt", way);
        project.fresh_once(&format!("{way} failed and wrote its input"));
    }
}

#[test]
fn a_run_that_looked_for_no_pass_and_saw_no_failure_leaves_the_pass() {
    let project = project(COMMAND);
    project.fresh_once("the first run");
    run(&project, &["--no-cache", "t"], &[], 0);
    project.reused("a green run that looked for no pass");
    stopped(&project, "--no-cache");
    project.reused("a stopped run that looked for no pass");
}

/// Another target's failure stops the run while this one still works. That says nothing of it.
#[test]
fn a_target_stopped_by_the_failure_of_another_one_keeps_its_pass() {
    let share = "[share]\ncpu = '4'\nmemory = '2GiB'\n";
    let bad = "threads = 1\n[target.bad]\nrunner = 'command'\nselection = 'opt-in'\nthreads = 1\n\
               command = ['sh', '-c', 'while [ ! -e .git/ready ]; do sleep 0.05; done; exit 1']\n";
    let mut project = project(&format!("{share}{COMMAND}{bad}"));
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.fresh_once("the first run");
    // Nothing ever releases `t`, so the run ends only because it stops `t`.
    project.write(".git/hold", "");
    let mut command = project.sample.kept_command();
    command.envs(project.capacity);
    command.args(["run", "--json", "--no-cache", "t", "bad"]);
    let run = crate::common::busy::piped(&mut command);
    let limit = std::time::Duration::from_secs(60);
    let out = crate::common::interrupt::output_within(run, limit, "the run did not stop `t`");
    let (report, exit) = document(&out);
    assert_eq!(exit, 1, "{report}");
    for mark in ["hold", "ready"] {
        fs::remove_file(project.git.join(mark)).expect("removed");
    }
    project.reused(&format!("only the other target failed: {report}"));
}

/// A run that found the pass and starts the target all the same has the last word, stopped or not.
#[test]
fn a_run_stopped_while_it_checks_a_pass_leaves_none() {
    let project = project(COMMAND);
    project.fresh_once("the first run");
    run(&project, &["--cache-shadow", "t"], &[], 0);
    project.reused("a green check stores the pass again");
    stopped(&project, "--cache-shadow");
    project.fresh_once("the check never ended");
}

/// Interrupts a run of `t` while its test runs.
fn stopped(project: &Project, way: &str) {
    project.write(".git/hold", "");
    let mut command = project.sample.kept_command();
    command.args(["run", "--json", way, "t"]);
    let out = interrupt_when(&mut command, || project.git.join("ready").is_file());
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    for mark in ["hold", "ready"] {
        fs::remove_file(project.git.join(mark)).expect("removed");
    }
}

/// The two parents share one part, so the run refuses its pass and starts it, although it looked
/// for the passes of its other targets.
#[test]
fn a_part_of_two_selected_targets_ends_its_pass_when_it_is_red() {
    let parents = "selection = 'opt-in'\n[target.one]\nrunner = 'parts'\nparts = ['t']\n\
                   [target.two]\nrunner = 'parts'\nparts = ['t']\n";
    let mut project = project(&format!("{COMMAND}{parents}"));
    project.capacity = Some(("FG_TEST_SHORT_RETIREMENT", "1"));
    for (marks, exit) in [(&["fail"][..], 1), (&["left"], 3)] {
        project.write("data/input.txt", marks[0]);
        project.fresh_once("before both parents run it");
        run(&project, &["one", "two"], marks, exit);
        project.fresh_once(&format!("the shared part ended with {marks:?}"));
    }
}

/// Both runs found no pass and started. The red one ended while the green one still ran, so the
/// green one began before the failure and does not take it back.
#[test]
fn a_green_run_that_began_before_another_one_failed_stores_no_pass() {
    // The share holds both runs at once.
    let share = "[share]\ncpu = '4'\nmemory = '2GiB'\n";
    let mut project = project(&format!("{share}{COMMAND}threads = 2\n"));
    project.capacity = Some(crate::common::FIXED_QUEUE);
    let (report, exit) = project.held(|project| {
        fs::remove_file(project.git.join("hold")).expect("removed");
        run(project, &["t"], &["fail"], 1);
        project.write(".git/hold", "");
    });
    assert_eq!(exit, 0, "{report}");
    project.fresh_once("another run was red meanwhile");
}

/// A run over an uncommitted setting stores a pass and reuses none, until the commit.
#[test]
fn a_red_run_over_a_draft_ends_the_pass_that_its_commit_would_reuse() {
    let project = project(COMMAND);
    for way in [&["t"][..], &["--cache-shadow", "t"], &["--no-cache", "t"]] {
        project.write(".fastignore", &format!("/logs/\n# {way:?}\n"));
        project.fresh("the draft");
        run(&project, way, &["fail"], 1);
        commit(project.root(), "the setting");
        project.fresh_once(&format!("the draft was red in {way:?}"));
    }
}

/// A step that a target needs is part of what its pass says.
#[test]
fn a_step_that_failed_ends_the_pass_of_the_target_that_needs_it() {
    let step = "needs = ['made']\n[step.made]\ninputs = []\n\
                command = ['sh', '-c', 'test ! -e .git/broken']\n";
    let project = project(&format!("{COMMAND}{step}"));
    for way in WAYS {
        project.write("data/input.txt", way);
        project.fresh_once("before the step fails");
        let before = project.ran();
        run(&project, &[way, "t"], &["broken"], 3);
        assert_eq!(project.ran(), before, "the step came first");
        project.fresh_once(&format!("the step failed under {way}"));
    }
}
