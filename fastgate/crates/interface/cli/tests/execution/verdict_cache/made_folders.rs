//! Folders that a recipe or a command of a resource makes before its target starts: a new one,
//! and one that a recipe clears and makes again as most bundlers do. What the recipe says it makes
//! keeps the pass, and what the test reads there counts as it does in a folder that was there
//! before.

use super::whole::{CHECK, Project, why};
use crate::common::{commit, document, target};
use serde_json::Value;
use std::fs;

/// Two checks of the note and `data`. Each test reads `data/dist/made`.
const LANES: &str = "\
paths: ['note', 'data/**']
custom:
  unit: { type: test, run: [sh, note], reads: ['data/**'], recipes: NEEDS }
  other: { type: test, run: [sh, note], reads: ['data/**'], recipes: NEEDS }
";
/// Notes the run, holds it while `hold` is there, and reads the file.
const READS: &str = "echo run >> 'GIT/ran'\ngrep -q good data/dist/made || exit 1\n\
                     if [ -e 'GIT/hold' ]; then : > 'GIT/ready'; \
                     while [ ! -e 'GIT/release' ]; do sleep 0.05; done; fi\n\
                     cat data/dist/made\n";
const SAID: &str = "reads: ['seed/input.txt']\nwrites: ['data/dist/**']\n";

/// As [`SAID`], with the input beside the folder that the recipe makes.
const BESIDE: &str = "reads: ['data/input.txt']\nwrites: ['data/dist/**']\n";

fn recipe(name: &str, command: &str, says: &str) -> (String, String) {
    (
        format!("recipes/{name}.yaml"),
        format!("run: ['sh', '-c', '{command}']\n{says}"),
    )
}

/// A project whose targets need the `recipes`. Git ignores what they make.
fn project(needs: &str, recipes: &[(String, String)]) -> Project {
    of_lanes(LANES, needs, recipes)
}

fn of_lanes(lanes: &str, needs: &str, recipes: &[(String, String)]) -> Project {
    let lanes = lanes.replace("NEEDS", needs);
    let mut files: Vec<(&str, &str)> = vec![("boundaries/app.yaml", &lanes)];
    files.extend(recipes.iter().map(|(p, c)| (p.as_str(), c.as_str())));
    let project = Project::custom_with(&files);
    project.write(
        ".gitignore",
        "/target\n/data/dist\n/data/shelf/new/\n/data/aside.out\n/built/\n",
    );
    project.write("seed/input.txt", "good");
    project.write("data/input.txt", "good");
    project.write("data/src/kept.txt", "a source");
    project.write("data/shelf/kept.txt", "a source");
    project.write("note", READS);
    commit(project.root(), "a recipe before the tests");
    project
}

/// One run of both targets, which share their recipes: how many were reused, and the exit.
fn both(project: &Project) -> (usize, i32, Value) {
    run(project, &[CHECK, "app.other"])
}

fn run(project: &Project, names: &[&str]) -> (usize, i32, Value) {
    let mut command = project.sample.kept_command();
    let command = command.args(["run", "--only", "tests", "--json", "--no-fail-fast"]);
    let out = command.args(names).output();
    let (report, exit) = document(&out.expect("the binary runs"));
    let reused = |name: &&str| !target(&report, name)["reused"].is_null();
    let count = names.iter().filter(|name| reused(name)).count();
    (count, exit, report)
}

/// The recipe makes the file only where it is missing, so an edit of the file stays, and the next
/// run has to read it.
#[test]
fn a_file_in_a_folder_that_a_step_made_new_counts_once_a_test_read_it() {
    let makes = "mkdir -p data/dist; [ -f data/dist/made ] || cp seed/input.txt data/dist/made";
    for says in [
        SAID,
        "reads: ['seed/input.txt']\nwrites: ['data/dist/made']\n",
    ] {
        let project = project("['make']", &[recipe("make", makes, says)]);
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
    let project = project("['make']", &[recipe("make", makes, SAID)]);
    let report = project.run_held(|project| project.write("data/dist/made", "good, by another"));
    assert!(!why(&report).contains("was stored"), "{report}");
    project.fresh_once("nothing was stored for the changed file");
}

/// The command that makes the file stands in a script, because a file that the resource names counts
/// by itself.
#[cfg(target_os = "linux")]
#[test]
fn a_file_in_a_folder_that_a_resource_made_new_counts_once_a_test_read_it() {
    const MAKES: &str =
        "mkdir -p data/dist\n[ -f data/dist/made ] || cp seed/input.txt data/dist/made\n";
    for (uses, commands) in [
        (
            "dump.main",
            "    run: [sh, seed/makes]\n    ready: ['true']\n",
        ),
        (
            "dump.main: { refresh: true }",
            "    run: ['true']\n    ready: ['true']\n    refresh: [sh, seed/makes]\n",
        ),
    ] {
        let target_yaml = format!(
            "paths: ['note', 'data/**']\ncustom:\n  unit:\n    type: test\n    run: [sh, note]\n    \
             reads: ['data/**']\n    resources: [{uses}]\n"
        );
        let resource = format!("services:\n  main:\n    reads: ['seed/*']\n{commands}");
        let project = Project::custom_with(&[
            ("boundaries/app.yaml", &target_yaml),
            ("resources/dump.yaml", &resource),
        ]);
        project.write(".gitignore", "/target\n/data/dist\n");
        project.write("seed/input.txt", "good");
        project.write("seed/makes", MAKES);
        project.write("note", READS);
        commit(project.root(), "a resource before the test");
        project.fresh("the first run makes the folder");
        project.fresh_once("now the folder is there");
        project.write("data/dist/made", "bad");
        let (reused, exit, report) = run(&project, &[CHECK]);
        assert_eq!((reused, exit), (0, 1), "{commands}: {report}");
    }
}

/// The ways of a recipe to clear and make its folder, each with the `recipes` of the targets.
fn clearing() -> [(&'static str, Vec<(String, String)>); 5] {
    let again = "rm -rf data/dist; mkdir -p data/dist; cat data/input.txt > data/dist/made";
    let nested = "rm -rf data/dist; mkdir -p data/dist/assets/a; cp data/input.txt data/dist/made; \
                  cp data/input.txt data/dist/assets/a/b";
    let deeper = "reads: ['data/input.txt']\nwrites: ['data/dist/made', 'data/dist/assets/**']\n";
    let linked =
        "rm -rf data/shelf/new; mkdir data/shelf/new; cp data/input.txt data/shelf/new/made";
    let through = "reads: ['data/input.txt', 'data/shelf/kept.txt']\nwrites: ['data/dist/**']\n";
    let first = "rm -rf data/dist; mkdir data/dist; cp data/input.txt data/dist/one";
    let second = "rm -rf data/dist/two; mkdir data/dist/two; cp data/input.txt data/dist/made";
    let one = "reads: ['data/input.txt']\nwrites: ['data/dist/one']\n";
    let two = "recipes: [first]\nreads: ['data/input.txt']\nwrites: ['data/dist/two/**', 'data/dist/made']\n";
    [
        ("['make']", vec![recipe("make", again, BESIDE)]),
        ("['make']", vec![recipe("make", nested, deeper)]),
        ("['make']", vec![recipe("make", linked, through)]),
        (
            "['first', 'second']",
            vec![recipe("first", first, one), recipe("second", second, two)],
        ),
        (
            "['make', 'aside']",
            vec![
                recipe("make", again, BESIDE),
                recipe(
                    "aside",
                    ": > data/aside.out",
                    "reads: ['data/src/**']\nwrites: ['data/aside.out']\n",
                ),
            ],
        ),
    ]
}

#[test]
fn a_step_that_clears_and_makes_its_folder_again_keeps_the_pass() {
    for (needs, recipes) in clearing() {
        let project = project(needs, &recipes);
        #[cfg(unix)]
        if recipes[0].1.contains("shelf") {
            fs::create_dir_all(project.root().join("data/shelf/new")).expect("a folder");
            let link = project.root().join("data/dist");
            std::os::unix::fs::symlink("shelf/new", link).expect("a link");
        }
        for text in ["good", "good two", "good three"] {
            project.write("data/input.txt", text);
            project.fresh_once(&format!("{text}, {recipes:?}"));
        }
        for text in ["good four", "good five"] {
            project.write("data/input.txt", text);
            let (reused, exit, report) = both(&project);
            assert_eq!((reused, exit), (0, 0), "{text}, {recipes:?}: {report}");
            let (reused, exit, report) = both(&project);
            assert_eq!((reused, exit), (2, 0), "{text}, {recipes:?}: {report}");
        }
    }
}

/// As [`clearing`], but the recipe puts a new file in the place of the old one, and the targets
/// reach that file by a line of `reads` alone: one that spells it out, or a glob.
fn replacing() -> [(&'static str, Project); 3] {
    let next = "mkdir -p data/dist; cat data/input.txt > data/dist/next; \
                mv data/dist/next data/dist/made";
    ["data/dist/made", "data/dist/*", "data/dist/**"].map(|read| {
        let lanes = format!(
            "paths: ['note']\ncustom:\n  \
             unit: {{ type: test, run: [sh, note], reads: ['{read}'], recipes: NEEDS }}\n  \
             other: {{ type: test, run: [sh, note], reads: ['{read}'], recipes: NEEDS }}\n"
        );
        let recipes = [recipe("make", next, BESIDE)];
        (read, of_lanes(&lanes, "['make']", &recipes))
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

/// Another program does during the test what the recipe does before it.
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

/// Only what the recipes said they make is let off, and only until the target starts.
#[test]
fn a_folder_that_anything_else_replaces_still_costs_the_pass() {
    let again = "rm -rf data/dist; mkdir data/dist; cat data/input.txt > data/dist/made";
    let reads = "reads: ['data/input.txt', 'data/src/**']\nwrites: ['data/dist/**']\n";
    let project_of = |command: &str| project("['make']", &[recipe("make", command, reads)]);

    // Another program replaces the recipe's folder, with the same content, while the test runs.
    let project = project_of(again);
    project.fresh_once("the recipe alone");
    project.write("data/input.txt", "good two");
    let report = project.run_held(|project| {
        let made = project.root().join("data/dist");
        fs::rename(&made, project.root().join("built")).expect("moved");
        fs::create_dir(&made).expect("a folder");
        fs::copy(project.root().join("built/made"), made.join("made")).expect("a copy");
    });
    assert!(!why(&report).contains("was stored"), "{report}");
    project.fresh_once("nothing was stored for the replaced folder");

    // It makes and removes a name in the folder above, which the recipe moved before the test.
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
