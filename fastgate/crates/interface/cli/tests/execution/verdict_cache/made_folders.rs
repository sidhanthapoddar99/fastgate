//! Folders that a step or a command of a resource makes before its target starts: a new one, and one
//! that a step clears and makes again as most bundlers do. What the step says it makes keeps the
//! pass, and what the test reads there counts as it does in a folder that was there before.

use super::whole::{Project, why};
use crate::common::{commit, document, target};
use serde_json::Value;
use std::fs;

/// Two lanes of the note and `data`. Each test reads `data/dist/made`.
const LANES: &str = "[boundary.fixture]\npaths = ['note', 'data/**']\n\
                     [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\nneeds = NEEDS\n\
                     [target.u]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\nneeds = NEEDS\n";
/// Notes the run, holds it while `hold` is there, and reads the file.
const READS: &str = "echo run >> 'GIT/ran'\ngrep -q good data/dist/made || exit 1\n\
                     if [ -e 'GIT/hold' ]; then : > 'GIT/ready'; \
                     while [ ! -e 'GIT/release' ]; do sleep 0.05; done; fi\n\
                     cat data/dist/made\n";
const SAID: &str = "inputs = ['seed/input.txt']\noutputs = ['data/dist/**']\n";

/// As [`SAID`], with the input beside the folder that the step makes.
const BESIDE: &str = "inputs = ['data/input.txt']\noutputs = ['data/dist/**']\n";

fn step(name: &str, command: &str, says: &str) -> String {
    format!("[step.{name}]\ncommand = ['sh', '-c', '{command}']\n{says}")
}

/// A project whose targets need the `steps`. Git ignores what they make.
fn project(needs: &str, steps: &[String]) -> Project {
    of_lanes(LANES, needs, steps)
}

fn of_lanes(lanes: &str, needs: &str, steps: &[String]) -> Project {
    let lanes = lanes.replace("NEEDS", needs);
    let project = Project::command(&format!("{lanes}{}", steps.concat()));
    project.write(
        ".gitignore",
        "/target\n/data/dist\n/data/shelf/new/\n/built/\n",
    );
    project.write("seed/input.txt", "good");
    project.write("data/input.txt", "good");
    project.write("data/src/kept.txt", "a source");
    project.write("data/shelf/kept.txt", "a source");
    project.write("note", READS);
    commit(project.root(), "a step before the tests");
    project
}

/// One run of both targets, which share their steps: how many were reused, and the exit.
fn both(project: &Project) -> (usize, i32, Value) {
    run(project, &["t", "u"])
}

fn run(project: &Project, names: &[&str]) -> (usize, i32, Value) {
    let mut command = project.sample.kept_command();
    let command = command.args(["run", "--json", "--no-fail-fast"]);
    let out = command.args(names).output();
    let (report, exit) = document(&out.expect("the binary runs"));
    let reused = |name: &&str| !target(&report, name)["reused"].is_null();
    let count = names.iter().filter(|name| reused(name)).count();
    (count, exit, report)
}

/// The step makes the file only where it is missing, so an edit of the file stays, and the next run
/// has to read it.
#[test]
fn a_file_in_a_folder_that_a_step_made_new_counts_once_a_test_read_it() {
    let makes = "mkdir -p data/dist; [ -f data/dist/made ] || cp seed/input.txt data/dist/made";
    for says in [SAID, "inputs = ['seed/input.txt']\n"] {
        let project = project("['make']", &[step("make", makes, says)]);
        project.fresh_once("the first run makes the folder");
        project.write("data/dist/made", "bad");
        let (reused, exit, report) = both(&project);
        assert_eq!((reused, exit), (0, 1), "{says}: {report}");

        fs::remove_dir_all(project.root().join("data/dist")).expect("removed");
        project.write("seed/input.txt", "good again");
        let (reused, exit, report) = both(&project);
        assert_eq!((reused, exit), (0, 0), "{says}: {report}");
        assert_eq!(both(&project).0, 2, "{says}");
        project.write("data/dist/made", "bad");
        let (reused, exit, report) = both(&project);
        assert_eq!((reused, exit), (0, 1), "two targets, {says}: {report}");
    }
}

#[test]
fn a_file_in_a_new_folder_that_moves_during_the_test_costs_the_pass() {
    let makes = "mkdir -p data/dist; cp seed/input.txt data/dist/made";
    let project = project("['make']", &[step("make", makes, SAID)]);
    let report = project.run_held(|project| project.write("data/dist/made", "good, by another"));
    assert!(!why(&report).contains("was stored"), "{report}");
    project.fresh_once("nothing was stored for the changed file");
}

/// The command that makes the file stands in a script, because a file that the resource names counts
/// by itself.
#[cfg(target_os = "linux")]
#[test]
fn a_file_in_a_folder_that_a_resource_made_new_counts_once_a_test_read_it() {
    const TARGET: &str = "[boundary.fixture]\npaths = ['note', 'data/**']\nresources = ['dump']\n\
                          [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\n";
    const MAKES: &str =
        "mkdir -p data/dist\n[ -f data/dist/made ] || cp seed/input.txt data/dist/made\n";
    let inputs = "inputs: ['seed/*']\n";
    for commands in [
        "prepare:\n  - run: [sh, seed/makes]\nstart:\n  - run: ['true']\nstop: []\n",
        "start:\n  - run: [sh, seed/makes]\nstop: []\n",
    ] {
        let project = Project::command(TARGET);
        project.write(".gitignore", "/target\n/data/dist\n");
        project.write(
            ".fastgate/resources/dump.yaml",
            &format!("{inputs}{commands}"),
        );
        project.write("seed/input.txt", "good");
        project.write("seed/makes", MAKES);
        project.write("note", READS);
        commit(project.root(), "a resource before the test");
        project.fresh_once("the first run makes the folder");
        project.write("data/dist/made", "bad");
        let (reused, exit, report) = run(&project, &["t"]);
        assert_eq!((reused, exit), (0, 1), "{commands}: {report}");
    }
}

/// The ways of a step to clear and make its folder, each with the `needs` of the targets.
fn clearing() -> [(&'static str, Vec<String>); 5] {
    let again = "rm -rf data/dist; mkdir -p data/dist; cat data/input.txt > data/dist/made";
    let nested = "rm -rf data/dist; mkdir -p data/dist/assets/a; cp data/input.txt data/dist/made; \
                  cp data/input.txt data/dist/assets/a/b";
    let deeper =
        "inputs = ['data/input.txt']\noutputs = ['data/dist/made', 'data/dist/assets/**']\n";
    let linked =
        "rm -rf data/shelf/new; mkdir data/shelf/new; cp data/input.txt data/shelf/new/made";
    let through =
        "inputs = ['data/input.txt', 'data/shelf/kept.txt']\noutputs = ['data/dist/**']\n";
    let first = "rm -rf data/dist; mkdir data/dist; cp data/input.txt data/dist/one";
    let second = "rm -rf data/dist/two; mkdir data/dist/two; cp data/input.txt data/dist/made";
    let one = "inputs = ['data/input.txt']\noutputs = ['data/dist/one']\n";
    let two = "inputs = ['data/input.txt']\noutputs = ['data/dist/two/**', 'data/dist/made']\n";
    [
        ("['make']", vec![step("make", again, BESIDE)]),
        ("['make']", vec![step("make", nested, deeper)]),
        ("['make']", vec![step("make", linked, through)]),
        (
            "['first', 'second']",
            vec![step("first", first, one), step("second", second, two)],
        ),
        (
            "['make', 'aside']",
            vec![
                step("make", again, BESIDE),
                step("aside", "true", "inputs = ['data/src/**']\n"),
            ],
        ),
    ]
}

#[test]
fn a_step_that_clears_and_makes_its_folder_again_keeps_the_pass() {
    for (needs, steps) in clearing() {
        let project = project(needs, &steps);
        #[cfg(unix)]
        if steps[0].contains("shelf") {
            fs::create_dir_all(project.root().join("data/shelf/new")).expect("a folder");
            let link = project.root().join("data/dist");
            std::os::unix::fs::symlink("shelf/new", link).expect("a link");
        }
        for text in ["good", "good two", "good three"] {
            project.write("data/input.txt", text);
            project.fresh_once(&format!("{text}, {steps:?}"));
        }
        for text in ["good four", "good five"] {
            project.write("data/input.txt", text);
            let (reused, exit, report) = both(&project);
            assert_eq!((reused, exit), (0, 0), "{text}, {steps:?}: {report}");
            let (reused, exit, report) = both(&project);
            assert_eq!((reused, exit), (2, 0), "{text}, {steps:?}: {report}");
        }
    }
}

/// As [`clearing`], but the step puts a new file in the place of the old one, and the targets reach
/// that file by a line of `reads` alone: one that spells it out, or a glob.
fn replacing() -> [(&'static str, Project); 3] {
    let next = "mkdir -p data/dist; cat data/input.txt > data/dist/next; \
                mv data/dist/next data/dist/made";
    ["data/dist/made", "data/dist/*", "data/dist/**"].map(|read| {
        let reads = format!("['note']\nreads = ['{read}']");
        let lanes = LANES.replace("['note', 'data/**']", &reads);
        let steps = [step("make", next, BESIDE)];
        (read, of_lanes(&lanes, "['make']", &steps))
    })
}

#[test]
fn a_step_that_replaces_its_file_keeps_the_pass_however_a_read_reaches_it() {
    for (read, project) in replacing() {
        let green = |wants: Option<usize>| {
            let (reused, exit, report) = both(&project);
            let wants = wants.unwrap_or(reused);
            assert_eq!((reused, exit), (wants, 0), "{read}: {report}");
        };
        // The file is new to the first run, which costs one run more.
        for wants in [None, None, Some(2)] {
            green(wants);
        }
        for text in ["good two", "good three"] {
            project.write("data/input.txt", text);
            green(Some(0));
            green(Some(2));
        }
        project.write("data/input.txt", "good four");
        project.fresh_once(&format!("one target, {read}"));
    }
}

/// Another program does during the test what the step does before it.
#[test]
fn a_file_of_a_step_that_anything_else_replaces_still_costs_the_pass() {
    for (read, project) in replacing() {
        project.fresh("the file is new");
        project.write("data/input.txt", "good two");
        let report = project.run_held(|project| {
            project.write("data/dist/next", "good, by another");
            let dist = project.root().join("data/dist");
            fs::rename(dist.join("next"), dist.join("made")).expect("moved");
        });
        assert!(!why(&report).contains("was stored"), "{read}: {report}");
        project.fresh_once(&format!("nothing was stored for the other file, {read}"));
    }
}

/// Only what the steps said they make is let off, and only until the target starts.
#[test]
fn a_folder_that_anything_else_replaces_still_costs_the_pass() {
    let again = "rm -rf data/dist; mkdir data/dist; cat data/input.txt > data/dist/made";
    let reads = "inputs = ['data/input.txt', 'data/src/**']\noutputs = ['data/dist/**']\n";
    let project_of = |command: &str| project("['make']", &[step("make", command, reads)]);

    // The step makes and removes a name in a folder of sources, which it does not say.
    let project = project_of(&format!("{again}; mkdir data/src/x; rmdir data/src/x"));
    for _ in 0..2 {
        let report = project.fresh("a folder that the step does not name");
        assert!(
            why(&report).contains("folder covered by a declared read"),
            "{report}"
        );
    }

    // Another program replaces the step's folder, with the same content, while the test runs.
    let project = project_of(again);
    project.fresh_once("the step alone");
    project.write("data/input.txt", "good two");
    let report = project.run_held(|project| {
        let made = project.root().join("data/dist");
        fs::rename(&made, project.root().join("built")).expect("moved");
        fs::create_dir(&made).expect("a folder");
        fs::copy(project.root().join("built/made"), made.join("made")).expect("a copy");
    });
    assert!(!why(&report).contains("was stored"), "{report}");
    project.fresh_once("nothing was stored for the replaced folder");

    // It makes and removes a name in the folder above, which the step moved before the test.
    project.write("data/input.txt", "good three");
    let report = project.run_held(|project| {
        project.write("data/for_a_moment", "");
        fs::remove_file(project.root().join("data/for_a_moment")).expect("removed");
    });
    assert!(
        why(&report).contains("folder covered by a declared read"),
        "{report}"
    );
}
