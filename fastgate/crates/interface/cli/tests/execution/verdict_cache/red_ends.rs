//! A target that was started and did not end green ends its stored pass over the same files,
//! whatever kept the run from a plain failure and whether or not the run had looked for the pass.
//! A run that looked for none and showed no failure takes nothing away.

use super::whole::{COMMAND, NOTE, Project};
use crate::common::interrupt::interrupt_when;
use crate::common::{commit, document};
use fastgate_base::test_wait::HUNG;
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Each line does what it says while `.git` holds the file it names.
const ENDS: &str = "if [ -e 'GIT/left' ]; then sleep 60 </dev/null >/dev/null 2>&1 & fi\n\
                    if [ -e 'GIT/slow' ]; then sleep 600; fi\n\
                    if [ -e 'GIT/writes' ]; then echo x > data/input.txt; exit 1; fi\n\
                    if [ -e 'GIT/deletes' ]; then rm data/input.txt; exit 1; fi\n\
                    if [ -e 'GIT/turns' ]; then rm data/input.txt; mkdir data/input.txt; exit 1; fi\n\
                    if [ -e 'GIT/reaches' ]; then rm data/beside/value.txt; exit 1; fi\n\
                    if [ -e 'GIT/swaps' ]; then mv data 'GIT/was'; mv 'GIT/other' data; exit 1; fi\n\
                    [ ! -e 'GIT/fail' ]\n";

/// A run that checks the stored pass, and one that looks for none.
const WAYS: [&str; 2] = ["--cache-shadow", "--no-cache"];

pub(super) fn project(config: &str) -> Project {
    let project = Project::command(config);
    project.write("note", &format!("{NOTE}{ENDS}"));
    commit(project.root(), "a test that can end in many ways");
    project
}

/// The report of `fastgate run` with `args`, which ends with `exit` while `.git` holds `marks`.
#[track_caller]
pub(super) fn run(project: &Project, args: &[&str], marks: &[&str], exit: i32) -> Value {
    run_at(project, project.root(), args, (marks, exit))
}

/// The same in the checkout at `folder`.
#[track_caller]
fn run_at(project: &Project, folder: &Path, args: &[&str], (marks, exit): (&[&str], i32)) -> Value {
    for name in marks {
        project.write(&format!(".git/{name}"), "");
    }
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).current_dir(folder);
    let out = command
        .args(["run", "--json"])
        .args(args)
        .output()
        .expect("the binary runs");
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

/// The checkout's index is as old as the first run, so it holds the very text that the test writes
/// back. The file changed all the same.
#[test]
fn a_failure_that_writes_back_an_older_text_ends_the_pass_of_the_newer_one() {
    let project = project(COMMAND);
    // The index takes a file that rested for two seconds, and counts its own age in whole seconds.
    for (text, rests) in [("x\n", 2_100), ("y", 1_100)] {
        project.write("data/input.txt", text);
        std::thread::sleep(std::time::Duration::from_millis(rests));
        project.fresh_once(text);
    }
    run(&project, &["--no-cache", "t"], &["writes"], 1);
    project.write("data/input.txt", "y");
    project.fresh_once("the test failed over this text and wrote the older one");
}

/// The checkout is new, so no index knows the file that the test deleted. Git still lists it.
#[test]
fn a_failure_that_deletes_a_tracked_file_ends_the_pass_that_knew_it() {
    let project = project(COMMAND);
    project.fresh_once("the first run");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    crate::common::git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    // The checkout itself made the file and its folder just now, which a file's time can lag.
    std::thread::sleep(std::time::Duration::from_millis(100));
    run_at(&project, &tree, &["--no-cache", "t"], (&["deletes"], 1));
    project.fresh_once("the test failed over this file and deleted it");
}

#[test]
fn a_failure_that_puts_a_folder_in_the_place_of_a_file_ends_the_pass_that_knew_it() {
    let project = project(COMMAND);
    project.fresh_once("the first run");
    run(&project, &["--no-cache", "t"], &["turns"], 1);
    fs::remove_dir(project.root().join("data/input.txt")).expect("removed");
    project.write("data/input.txt", "one");
    project.fresh_once("the test failed over the file and made it a folder");
}

/// The file lies in another boundary, and the target reaches it through a link alone.
#[cfg(unix)]
#[test]
fn a_failure_that_deletes_a_file_behind_a_link_ends_the_pass_that_knew_it() {
    let project = project(
        "[boundary.code]\npaths = ['note', 'data/**']\n[boundary.beside]\npaths = ['beside/**']\n\
         [target.t]\nboundary = 'code'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
    );
    for name in ["value.txt", "other.txt"] {
        project.write(&format!("beside/{name}"), "one");
    }
    std::os::unix::fs::symlink("../beside", project.root().join("data/beside")).expect("a link");
    commit(project.root(), "a link to another boundary");
    project.fresh_once("the first run");
    run(&project, &["--no-cache", "t"], &["reaches"], 1);
    project.write("beside/value.txt", "one");
    project.fresh_once("the test failed over this file and deleted it");
}

/// The file under the same name has old times too, so only the folder above it says that it is new.
#[cfg(unix)]
#[test]
fn a_failure_that_swaps_a_folder_ends_the_pass_that_knew_its_files() {
    let project = project(COMMAND);
    project.write("data/sub/value.txt", "one");
    commit(project.root(), "a folder in a folder");
    project.write(".git/other/sub/value.txt", "two");
    project.write(".git/other/input.txt", "one");
    project.fresh_once("the first run");
    // The index counts its own age in whole seconds.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    run(&project, &["--no-cache", "t"], &["swaps"], 1);
    fs::remove_dir_all(project.root().join("data")).expect("removed");
    fs::rename(project.git.join("was"), project.root().join("data")).expect("back");
    project.fresh_once("the test failed over the first folder and swapped it");
}

/// The step wrote the input before the target began, so the failure is known to be over the files as
/// they are. The passes over other files say nothing of these.
#[test]
fn a_failure_after_a_step_wrote_an_input_leaves_the_pass_of_other_files() {
    let step = "needs = ['made']\n[step.made]\ninputs = []\n\
                command = ['sh', '-c', 'test ! -e .git/makes || printf made > data/made.txt; sleep 0.1']\n";
    let project = project(&format!("{COMMAND}{step}"));
    project.write("data/made.txt", "made");
    commit(project.root(), "what the step makes");
    project.fresh_once("the first text");
    project.write("data/input.txt", "other");
    run(&project, &["--no-cache", "t"], &["fail", "makes"], 1);
    project.write("data/input.txt", "one");
    project.reused("only the other text was red");
}

/// Nothing can key the target once a folder of its `PATH` is gone, so no pass is known to stand.
#[cfg(unix)]
#[test]
fn a_failure_that_takes_away_what_the_key_needs_ends_the_pass() {
    let tools = tempfile::tempdir().expect("a folder");
    let (there, gone) = (tools.path().join("bin"), tools.path().join("gone"));
    fs::create_dir(&there).expect("a folder");
    let (at, to) = (there.display(), gone.display());
    let project = Project::command(&format!(
        "[target.t]\nrunner = 'command'\ncommand = ['/bin/sh', 'note']\nenv = {{ PATH = '{at}' }}\n"
    ));
    let moves = format!("if [ -e 'GIT/moves' ]; then /bin/mv '{at}' '{to}'; exit 1; fi\n");
    project.write("note", &format!("{NOTE}{moves}"));
    commit(project.root(), "a test that can lose its tools");
    project.fresh_once("before the failure");
    run(&project, &["--no-cache", "t"], &["moves"], 1);
    fs::rename(&gone, &there).expect("back");
    project.fresh_once("the test failed and took its tools away");
}

/// The run elsewhere began over the same files and failed after it had changed them. No key says
/// over which files it did, so no run that was under way then keeps a pass.
#[test]
fn a_failure_over_unknown_files_ends_the_pass_that_a_run_elsewhere_is_making() {
    let machine = "[machine]\ncpu = '4'\nmemory = '2GiB'\n";
    let mut project = project(&format!("{machine}{COMMAND}parallel = false\n"));
    project.capacity = Some(crate::common::FIXED_QUEUE);
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    crate::common::git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    let (report, exit) = project.held(|project| {
        fs::remove_file(project.git.join("hold")).expect("removed");
        run_at(project, &tree, &["--no-cache", "t"], (&["writes"], 1));
        project.write(".git/hold", "");
    });
    assert_eq!(exit, 0, "{report}");
    project.fresh_once("a run elsewhere failed meanwhile");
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
    let machine = "[machine]\ncpu = '4'\nmemory = '2GiB'\n";
    let bad = "parallel = false\n[target.bad]\nrunner = 'command'\nselection = 'opt-in'\nparallel = false\n\
               command = ['sh', '-c', 'while [ ! -e .git/ready ]; do sleep 0.05; done; exit 1']\n";
    let mut project = project(&format!("{machine}{COMMAND}{bad}"));
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.fresh_once("the first run");
    // Nothing ever releases `t`, so the run ends only because it stops `t`.
    project.write(".git/hold", "");
    let mut command = project.sample.kept_command();
    command.envs(project.capacity);
    command.args(["run", "--json", "--no-cache", "t", "bad"]);
    let run = crate::common::busy::piped(&mut command);
    let out = crate::common::interrupt::output_within(run, HUNG, "the run did not stop `t`");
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

/// The two parents run one part after different steps, so the run refuses its pass and starts it,
/// although it looked for the passes of its other targets.
#[test]
fn a_part_of_two_selected_targets_ends_its_pass_when_it_is_red() {
    let parents = "selection = 'opt-in'\n[target.one]\nrunner = 'parts'\nparts = ['t']\n\
                   needs = ['ready']\n[target.two]\nrunner = 'parts'\nparts = ['t']\n\
                   [step.ready]\ncommand = ['true']\n";
    let mut project = project(&format!("{COMMAND}{parents}"));
    project.capacity = Some(("FG_TEST_SHORT_RETIREMENT", "1"));
    for (marks, exit) in [(&["fail"][..], 1), (&["left"], 3)] {
        project.write("data/input.txt", marks[0]);
        project.fresh_once("before both parents run it");
        run(&project, &["one", "two"], marks, exit);
        project.fresh_once(&format!("the shared part ended with {marks:?}"));
    }
}

/// The key leaves out an ignored file that a test opens, so the pass holds it beside the key. The file
/// is another one at the look and at the end, but was the pass's own while the test read it and
/// failed. No look at either end can tell, so every failure ends the pass.
#[cfg(target_os = "linux")]
#[test]
fn a_failure_ends_the_pass_over_an_ignored_file_that_came_back_only_while_the_test_ran() {
    let project = project(
        "[boundary.code]\npaths = ['note', 'data/**']\n\
         [target.t]\nboundary = 'code'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
    );
    let log = "data/fixture.log";
    project.write(".gitignore", &format!("/{log}\n"));
    let reads = format!(
        "if [ -e 'GIT/flips' ]; then echo good > {log}; fi\nread -r line < {log}\n\
         if [ -e 'GIT/flips' ]; then echo bad > {log}; exit 1; fi\n"
    );
    project.write("note", &format!("{NOTE}{reads}{ENDS}"));
    commit(project.root(), "a test that opens an ignored file");
    project.write(log, "good\n");
    project.fresh_once("the first text");
    project.write(log, "bad\n");
    run(&project, &["t"], &["flips"], 1);
    project.write(log, "good\n");
    project.fresh_once("the test was red over the first text");
}

/// A step that the run needs after its look puts the ignored file back, so the test is red over the
/// very files of the older pass.
#[cfg(target_os = "linux")]
#[test]
fn a_failure_after_an_ignored_file_was_put_back_ends_the_pass_over_it() {
    let project = project(&format!(
        "[boundary.code]\npaths = ['note', 'data/**']\n[target.t]\nboundary = 'code'\n\
         runner = 'command'\ncommand = ['sh', 'note']\n{}",
        puts_back("good", "data/fixture.log")
    ));
    let log = "data/fixture.log";
    project.write(".gitignore", &format!("/{log}\n"));
    let reads = format!("read -r line < {log}\n");
    project.write("note", &format!("{NOTE}{reads}{ENDS}"));
    commit(project.root(), "a test that opens an ignored file");
    project.write(log, "good\n");
    project.fresh_once("the first text");
    project.write(log, "bad\n");
    run(&project, &["t"], &["back", "fail"], 1);
    project.fresh_once("the test was red over the first text");
}

/// The same for a file that the key holds. The run looked for a pass over the text that its step then
/// replaced.
#[test]
fn a_failure_after_an_input_was_put_back_ends_the_pass_over_it() {
    let step = puts_back("one", "data/input.txt");
    let project = project(&format!("{COMMAND}{step}"));
    project.write("data/input.txt", "one\n");
    project.fresh_once("the first text");
    project.write("data/input.txt", "two\n");
    project.fresh_once("the second text");
    project.write("data/input.txt", "three\n");
    run(&project, &["t"], &["back", "fail"], 1);
    project.fresh_once("the test was red over the first text");
    project.write("data/input.txt", "two\n");
    project.reused("no run was red over the second text");
}

/// A step of `t` that writes the line `text` to `file` while `.git` holds `back`.
fn puts_back(text: &str, file: &str) -> String {
    format!(
        "needs = ['made']\n[step.made]\ninputs = []\n\
         command = ['sh', '-c', 'test ! -e .git/back || echo {text} > {file}']\n"
    )
}

/// Both runs found no pass and started. The red one ended while the green one still ran, so the
/// green one began before the failure and does not take it back.
#[test]
fn a_green_run_that_began_before_another_one_failed_stores_no_pass() {
    // The machine holds both runs at once.
    let machine = "[machine]\ncpu = '4'\nmemory = '2GiB'\n";
    let mut project = project(&format!("{machine}{COMMAND}parallel = false\n"));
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

/// Such a step passes itself, but the target cannot start on what it left. The pass from before says
/// nothing of that, also once the link is gone.
#[test]
fn a_step_that_leads_its_output_elsewhere_ends_the_pass_of_the_target_that_needs_it() {
    let step = "needs = ['made']\n[step.made]\ninputs = []\noutputs = ['made/output']\n\
                command = ['sh', '-c', 'if [ -e .git/leads ]; then ln -s data made; fi']\n";
    let project = project(&format!("{COMMAND}{step}"));
    for way in WAYS {
        project.write("data/input.txt", way);
        project.fresh_once("before the step leads elsewhere");
        let before = project.ran();
        let report = run(&project, &[way, "t"], &["leads"], 3);
        assert_eq!(report["steps"][0]["passed"], true, "{report}");
        assert_eq!(project.ran(), before, "the step came first");
        fs::remove_file(project.root().join("made")).expect("the step's link");
        project.fresh_once(&format!("the output was elsewhere under {way}"));
    }
}
