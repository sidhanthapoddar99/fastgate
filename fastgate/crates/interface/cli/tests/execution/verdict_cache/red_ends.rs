//! A target that was started and did not end green ends its stored pass over the same files,
//! whatever kept the run from a plain failure and whether or not the run had looked for the pass.
//! A run that looked for none and showed no failure takes nothing away.

use super::untold;
use super::whole::{CHECK, CUSTOM, NOTE, Project};
use crate::common::interrupt::interrupt_when;
use crate::common::{assert_reused, commit, document, target};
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

/// It holds two runs at once.
const MACHINE: &str = "cpu=4 memory=2GiB";

pub(super) fn project(app: &str) -> Project {
    ending(Project::custom(app))
}

/// A project whose check waits for the recipe `made`, which runs the shell's `command` each time and
/// writes `file`.
fn behind(app: &str, command: &str, file: &str) -> Project {
    let app = format!("{app}    recipes: [made]\n");
    let made = format!("run:\n  - [sh, -c, '{command}']\nwrites: [{file}]\n");
    ending(Project::custom_with(&[
        ("boundaries/app.yaml", &app),
        ("recipes/made.yaml", &made),
    ]))
}

fn ending(project: Project) -> Project {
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
    let out = marked(project, marks, || {
        project
            .sample
            .kept_command()
            .envs(project.capacity)
            .current_dir(folder)
            .args(["run", "--only", "tests", "--json"])
            .args(args)
            .output()
            .expect("the binary runs")
    });
    let (report, ended) = document(&out);
    assert_eq!(ended, exit, "{args:?}, {marks:?}: {report}");
    report
}

fn marked<T>(project: &Project, marks: &[&str], run: impl FnOnce() -> T) -> T {
    for name in marks {
        project.write(&format!(".git/{name}"), "");
    }
    let result = run();
    for name in marks {
        fs::remove_file(project.git.join(name)).expect("removed");
    }
    result
}

#[derive(Clone, Copy, Debug)]
enum Way {
    Normal,
    Sample,
    NoCache,
}

const WAYS: [Way; 2] = [Way::Sample, Way::NoCache];

impl Way {
    /// Keep the variable in the key unchanged. Only the marker draws a sample.
    fn during<T>(self, project: &Project, run: impl FnOnce(&[&str]) -> T) -> T {
        match self {
            Self::Normal => run(&[]),
            Self::Sample => marked(project, &["draw"], || run(&[])),
            Self::NoCache => run(&["--no-cache"]),
        }
    }

    #[track_caller]
    fn run(self, project: &Project, marks: &[&str], exit: i32) -> Value {
        let before = project.ran();
        let report = self.during(project, |args| {
            marked(project, marks, || untold::run(project, args, exit))
        });
        assert_eq!(project.ran(), before + 1, "{self:?}: {report}");
        report
    }

    /// A committed input must have a matching pass before the recheck starts.
    #[track_caller]
    fn recheck(self, project: &Project, marks: &[&str], exit: i32) -> Value {
        let report = self.run(project, marks, exit);
        if matches!(self, Self::Sample) {
            let state = &target(&report, CHECK)["cache"]["state"];
            assert_eq!(state, "sampled", "{report}");
        }
        report
    }
}

/// Use the same draw variable on both sides of a recheck, including the reuse probe.
#[track_caller]
fn fresh_once(project: &Project) {
    Way::Normal.run(project, &[], 0);
    reused(project);
}

#[track_caller]
fn reused(project: &Project) {
    let before = project.ran();
    assert_reused(&untold::run(project, &[], 0), &[CHECK]);
    assert_eq!(project.ran(), before);
}

#[test]
fn a_target_that_leaves_a_process_running_ends_its_pass_with_or_without_a_failed_case() {
    for way in WAYS {
        for marks in [&["left"][..], &["left", "fail"]] {
            let mut project = project(CUSTOM);
            project.capacity = Some(("FG_TEST_SHORT_RETIREMENT", "1"));
            fresh_once(&project);
            let report = way.recheck(&project, marks, 3);
            assert!(report.to_string().contains("left running"), "{report}");
            fresh_once(&project);
        }
    }
}

/// The machine is said to be over-full, so the run does not judge the time and has no failed case.
#[test]
fn a_target_that_ran_into_its_time_cap_unjudged_ends_its_pass() {
    for way in WAYS {
        let mut project = project(&format!("{CUSTOM}    limit: 2s\n"));
        project.capacity = Some(("FG_TEST_LOAD_PER_CPU", "2"));
        fresh_once(&project);
        way.recheck(&project, &["slow"], 3);
        fresh_once(&project);
    }
}

/// Restoring the input after the failure must not bring back its old pass.
#[test]
fn a_failure_that_writes_an_input_ends_the_pass_of_the_files_as_they_were() {
    for way in WAYS {
        let project = project(CUSTOM);
        fresh_once(&project);
        way.recheck(&project, &["writes"], 1);
        project.write("data/input.txt", "one");
        fresh_once(&project);
    }
}

/// The checkout's index is as old as the first run, so it holds the very text that the test writes
/// back. The file changed all the same.
#[test]
fn a_failure_that_writes_back_an_older_text_ends_the_pass_of_the_newer_one() {
    let project = project(CUSTOM);
    // The index takes a file that rested for two seconds, and counts its own age in whole seconds.
    for (text, rests) in [("x\n", 2_100), ("y", 1_100)] {
        project.write("data/input.txt", text);
        std::thread::sleep(std::time::Duration::from_millis(rests));
        project.fresh_once(text);
    }
    run(&project, &["--no-cache", CHECK], &["writes"], 1);
    project.write("data/input.txt", "y");
    project.fresh_once("the test failed over this text and wrote the older one");
}

/// The checkout is new, so no index knows the file that the test deleted. Git still lists it.
#[test]
fn a_failure_that_deletes_a_tracked_file_ends_the_pass_that_knew_it() {
    let project = project(CUSTOM);
    project.fresh_once("the first run");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    crate::common::git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    // The checkout itself made the file and its folder just now, which a file's time can lag.
    std::thread::sleep(std::time::Duration::from_millis(100));
    run_at(&project, &tree, &["--no-cache", CHECK], (&["deletes"], 1));
    project.fresh_once("the test failed over this file and deleted it");
}

#[test]
fn a_failure_that_puts_a_folder_in_the_place_of_a_file_ends_the_pass_that_knew_it() {
    let project = project(CUSTOM);
    project.fresh_once("the first run");
    run(&project, &["--no-cache", CHECK], &["turns"], 1);
    fs::remove_dir(project.root().join("data/input.txt")).expect("removed");
    project.write("data/input.txt", "one");
    project.fresh_once("the test failed over the file and made it a folder");
}

/// The file lies in another boundary, and the target reaches it through a link alone.
#[cfg(unix)]
#[test]
fn a_failure_that_deletes_a_file_behind_a_link_ends_the_pass_that_knew_it() {
    let project = project(&CUSTOM.replace("'**'", "note, 'data/**'"));
    for name in ["value.txt", "other.txt"] {
        project.write(&format!("beside/{name}"), "one");
    }
    std::os::unix::fs::symlink("../beside", project.root().join("data/beside")).expect("a link");
    commit(project.root(), "a link to another boundary");
    project.fresh_once("the first run");
    run(&project, &["--no-cache", CHECK], &["reaches"], 1);
    project.write("beside/value.txt", "one");
    project.fresh_once("the test failed over this file and deleted it");
}

/// The file under the same name has old times too, so only the folder above it says that it is new.
#[cfg(unix)]
#[test]
fn a_failure_that_swaps_a_folder_ends_the_pass_that_knew_its_files() {
    let project = project(CUSTOM);
    project.write("data/sub/value.txt", "one");
    commit(project.root(), "a folder in a folder");
    project.write(".git/other/sub/value.txt", "two");
    project.write(".git/other/input.txt", "one");
    project.fresh_once("the first run");
    // The index counts its own age in whole seconds.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    run(&project, &["--no-cache", CHECK], &["swaps"], 1);
    fs::remove_dir_all(project.root().join("data")).expect("removed");
    fs::rename(project.git.join("was"), project.root().join("data")).expect("back");
    project.fresh_once("the test failed over the first folder and swapped it");
}

/// The recipe wrote the input before the target began, so the failure is known to be over the files as
/// they are. The passes over other files say nothing of these.
#[test]
fn a_failure_after_a_recipe_wrote_an_input_leaves_the_pass_of_other_files() {
    let command = "test ! -e .git/makes || printf made > data/made.txt; sleep 0.1";
    let project = behind(CUSTOM, command, "data/made.txt");
    project.write("data/made.txt", "made");
    commit(project.root(), "what the recipe makes");
    project.fresh_once("the first text");
    project.write("data/input.txt", "other");
    run(&project, &["--no-cache", CHECK], &["fail", "makes"], 1);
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
    let app = CUSTOM.replace("[sh, note]", "[/bin/sh, note]");
    let project = Project::custom(&format!("{app}    env: {{ PATH: '{at}' }}\n"));
    let moves = format!("if [ -e 'GIT/moves' ]; then /bin/mv '{at}' '{to}'; exit 1; fi\n");
    project.write("note", &format!("{NOTE}{moves}"));
    commit(project.root(), "a test that can lose its tools");
    project.fresh_once("before the failure");
    run(&project, &["--no-cache", CHECK], &["moves"], 1);
    fs::rename(&gone, &there).expect("back");
    project.fresh_once("the test failed and took its tools away");
}

/// The run elsewhere began over the same files and failed after it had changed them. No key says
/// over which files it did, so no run that was under way then keeps a pass.
#[test]
fn a_failure_over_unknown_files_ends_the_pass_that_a_run_elsewhere_is_making() {
    let mut project = project(&format!("{CUSTOM}    parallel: false\n"));
    project.sample.machine(MACHINE);
    project.capacity = Some(crate::common::FIXED_QUEUE);
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    crate::common::git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    let (report, exit) = project.held(|project| {
        fs::remove_file(project.git.join("hold")).expect("removed");
        run_at(project, &tree, &["--no-cache", CHECK], (&["writes"], 1));
        project.write(".git/hold", "");
    });
    assert_eq!(exit, 0, "{report}");
    project.fresh_once("a run elsewhere failed meanwhile");
}

#[test]
fn a_run_that_looked_for_no_pass_and_saw_no_failure_leaves_the_pass() {
    let project = project(CUSTOM);
    fresh_once(&project);
    Way::NoCache.recheck(&project, &[], 0);
    reused(&project);
    stopped(&project, Way::NoCache);
    reused(&project);
}

#[test]
fn a_run_stopped_while_it_checks_a_pass_leaves_none() {
    let project = project(CUSTOM);
    fresh_once(&project);
    Way::Sample.recheck(&project, &[], 0);
    reused(&project);
    stopped(&project, Way::Sample);
    fresh_once(&project);
}

/// Another target's failure stops the run while this one still works. That says nothing of it.
#[test]
fn a_target_stopped_by_the_failure_of_another_one_keeps_its_pass() {
    let bad = "    parallel: false\n  bad:\n    type: test\n    when: asked\n    parallel: false\n    \
               run: [sh, -c, 'while [ ! -e .git/ready ]; do sleep 0.05; done; exit 1']\n    reads: []\n";
    let mut project = project(&format!("{CUSTOM}{bad}"));
    project.sample.machine(MACHINE);
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.fresh_once("the first run");
    // Nothing ever releases `app.unit`, so the run ends only because it stops that.
    project.write(".git/hold", "");
    let mut command = project.sample.kept_command();
    command.envs(project.capacity);
    command.args(["run", "--json", "--no-cache", CHECK, "app.bad"]);
    let run = crate::common::busy::piped(&mut command);
    let out = crate::common::interrupt::output_within(run, HUNG, "the run did not stop `app.unit`");
    let (report, exit) = document(&out);
    assert_eq!(exit, 1, "{report}");
    for mark in ["hold", "ready"] {
        fs::remove_file(project.git.join(mark)).expect("removed");
    }
    project.reused(&format!("only the other target failed: {report}"));
}

/// Interrupts a run while its test runs.
fn stopped(project: &Project, way: Way) {
    way.during(project, |args| {
        project.write(".git/hold", "");
        let mut command = project.sample.kept_command();
        command.env("FG_TEST_DRAW_SAMPLES", project.git.join("draw"));
        command.args(["run", "--json", CHECK]).args(args);
        let out = interrupt_when(&mut command, || project.git.join("ready").is_file());
        assert_eq!(out.status.code(), Some(130), "{out:?}");
        for mark in ["hold", "ready"] {
            fs::remove_file(project.git.join(mark)).expect("removed");
        }
    });
}

/// The key leaves out an ignored file that a test opens, so the pass holds it beside the key. The file
/// is another one at the look and at the end, but was the pass's own while the test read it and
/// failed. No look at either end can tell, so every failure ends the pass.
#[cfg(target_os = "linux")]
#[test]
fn a_failure_ends_the_pass_over_an_ignored_file_that_came_back_only_while_the_test_ran() {
    let project = project(&CUSTOM.replace("'**'", "note, 'data/**'"));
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
    run(&project, &[CHECK], &["flips"], 1);
    project.write(log, "good\n");
    project.fresh_once("the test was red over the first text");
}

/// The recipe puts the ignored file back before the test starts, so the test is red over the very
/// files of the older pass, and the run that asked for none has to say so.
#[cfg(target_os = "linux")]
#[test]
fn a_failure_after_an_ignored_file_was_put_back_ends_the_pass_over_it() {
    let log = "data/fixture.log";
    let project = puts_back(&CUSTOM.replace("'**'", "note, 'data/**'"), "good", log);
    project.write(".gitignore", &format!("/{log}\n"));
    let reads = format!("read -r line < {log}\n");
    project.write("note", &format!("{NOTE}{reads}{ENDS}"));
    commit(project.root(), "a test that opens an ignored file");
    project.write(log, "good\n");
    project.fresh_once("the first text");
    project.write(log, "bad\n");
    run(&project, &["--no-cache", CHECK], &["back", "fail"], 1);
    project.fresh_once("the test was red over the first text");
}

/// The same for a file that the key holds.
#[test]
fn a_failure_after_an_input_was_put_back_ends_the_pass_over_it() {
    let project = puts_back(CUSTOM, "one", "data/input.txt");
    project.write("data/input.txt", "one\n");
    project.fresh_once("the first text");
    project.write("data/input.txt", "two\n");
    project.fresh_once("the second text");
    project.write("data/input.txt", "three\n");
    run(&project, &["--no-cache", CHECK], &["back", "fail"], 1);
    project.fresh_once("the test was red over the first text");
    project.write("data/input.txt", "two\n");
    project.reused("no run was red over the second text");
}

/// A project whose recipe writes the line `text` to `file` while `.git` holds `back`.
fn puts_back(app: &str, text: &str, file: &str) -> Project {
    let command = format!("if [ -e .git/back ]; then echo {text} > {file}; fi");
    behind(app, &command, file)
}

/// Both runs found no pass and started. The red one ended while the green one still ran, so the
/// green one began before the failure and does not take it back.
#[test]
fn a_green_run_that_began_before_another_one_failed_stores_no_pass() {
    let mut project = project(&format!("{CUSTOM}    parallel: false\n"));
    project.sample.machine(MACHINE);
    project.capacity = Some(crate::common::FIXED_QUEUE);
    let (report, exit) = project.held(|project| {
        fs::remove_file(project.git.join("hold")).expect("removed");
        run(project, &[CHECK], &["fail"], 1);
        project.write(".git/hold", "");
    });
    assert_eq!(exit, 0, "{report}");
    project.fresh_once("another run was red meanwhile");
}

/// A run over an uncommitted setting stores a pass and reuses none, until the commit.
#[test]
fn a_red_run_over_a_draft_ends_the_pass_that_its_commit_would_reuse() {
    let project = project(CUSTOM);
    for way in [Way::Normal, Way::Sample, Way::NoCache] {
        project.write(".fastignore", &format!("/logs/\n# {way:?}\n"));
        Way::Normal.run(&project, &[], 0);
        way.run(&project, &["fail"], 1);
        commit(project.root(), "the setting");
        fresh_once(&project);
    }
}
