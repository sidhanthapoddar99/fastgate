//! Files that a run writes again during its run. Equal bytes at the end prove nothing alone,
//! because another program can change such a file and put it back while a test reads it. Only a
//! committed `rewrites` line says that the target is the file's one writer.

use super::whole::{COMMAND, NOTE, Project, why};
use crate::common::{assert_moved, commit, document};
use serde_json::Value;
use std::fs;

/// The script of a command that writes `data/input.txt` again with the bytes it holds.
const REWRITES: &str = "kept=$(cat data/input.txt); printf '%s' \"$kept\" > data/input.txt\n";

/// A run that must start the test, store no pass and say that the file holds what it held.
#[track_caller]
fn put_back_unstored(report: &Value) {
    assert!(
        why(report).contains("holds what it held before"),
        "{report}"
    );
    assert!(!why(report).contains("was stored"), "{report}");
    assert!(
        why(report).contains("[target.t]\nrewrites = [\"data/input.txt\"]"),
        "{report}"
    );
}

/// Such as a test of a file watcher, which edits a fixture and puts it back. Repetition proves
/// nothing: an outside edit and its undo look the same on each run.
#[test]
fn a_suite_that_writes_an_undeclared_file_again_stores_no_pass_on_any_run() {
    let project = Project::command(COMMAND);
    let same = |project: &Project| {
        project.write("data/input.txt", "two");
        project.write("data/input.txt", "one");
    };
    for _ in 0..3 {
        let before = project.ran();
        let report = project.run_held(same);
        assert_eq!(project.ran(), before + 1, "{report}");
        put_back_unstored(&report);
    }
    project.fresh("no run stored a pass");

    let project = Project::command(COMMAND);
    project.write("note", &format!("{NOTE}{REWRITES}"));
    commit(project.root(), "a suite that writes its input again");
    for _ in 0..3 {
        let report = project.fresh("the suite writes the file on each run");
        put_back_unstored(&report);
    }
}

/// The committed config says that the target writes the file, so the bytes at its end answer for
/// it, and the bytes at its start stay in the key.
#[test]
fn a_suite_that_writes_a_declared_file_again_keeps_its_pass_from_the_first_run() {
    let declared = [
        format!("{COMMAND}rewrites = ['data/input.txt']\n"),
        format!(
            "[boundary.fixture]\npaths = ['**']\nrewrites = ['data/input.txt']\n{}",
            COMMAND.replace("[target.t]\n", "[target.t]\nboundary = 'fixture'\n")
        ),
        // A `parts` target runs nothing itself, so its line speaks of its parts.
        format!(
            "{COMMAND}selection = 'opt-in'\n[target.whole]\nrunner = 'parts'\nparts = ['t']\n\
             rewrites = ['data/input.txt']\n"
        ),
    ];
    for config in declared {
        let project = Project::command(&config);
        project.write("note", &format!("{NOTE}{REWRITES}"));
        commit(project.root(), "a suite that writes its input again");
        let report = project.fresh_once("the first run");
        assert!(why(&report).contains("was stored"), "{config}: {report}");
        project.write("data/input.txt", "two");
        project.fresh_once("an edit between runs");
        project.write("data/input.txt", "four");
        let report = project.run_held(|project| project.write("data/input.txt", "three"));
        assert!(
            why(&report).contains("`data/input.txt` changed during the command"),
            "{report}"
        );
        project.fresh_once("the run before ended with other bytes");
    }
}

/// Adding the line changes the key, and taking it out again finds the pass of before.
#[test]
fn a_rewrites_line_is_part_of_the_key_and_must_be_committed() {
    let project = Project::command(COMMAND);
    project.fresh_once("the first run");
    let declared = format!("{COMMAND}rewrites = ['data/input.txt']\n");
    project.configure(&declared);
    let report = project.fresh_once("the declaration");
    assert_moved(&report, "t", "configuration");
    project.configure(COMMAND);
    project.reused("the config of the first run");

    project.write(
        "fastgate.local.toml",
        "[target.t]\nrewrites = ['data/input.txt']\n",
    );
    for _ in 0..2 {
        let report = project.fresh("a declaration that no commit holds");
        assert!(why(&report).contains("commit"), "{report}");
    }
}

/// The ignored files that the command below writes again with the bytes they hold, such as
/// declarations a test generates: three in one folder and one in another.
const GENERATED: [&str; 4] = [
    "gen/types/a.d.ts",
    "gen/types/b.d.ts",
    "gen/types/c.d.ts",
    "gen/one/d.d.ts",
];

/// A suite that writes every file of [`GENERATED`] again, which `include` counts, with `extra`
/// at the end of its target's table.
fn generates(extra: &str) -> Project {
    let project = Project::command(&format!("include = ['gen/**']\n{COMMAND}{extra}"));
    project.write(".gitignore", "/target\n/gen/\n");
    for path in GENERATED {
        project.write(path, "kept");
    }
    let again = format!("for f in {}; do {REWRITE_ONE} done\n", GENERATED.join(" "));
    project.write("note", &format!("{NOTE}{again}"));
    commit(
        project.root(),
        "a suite that generates its declarations again",
    );
    project
}

/// Writes the file `$f` again with the bytes it holds.
const REWRITE_ONE: &str = "kept=$(cat \"$f\"); printf '%s' \"$kept\" > \"$f\";";

/// One run names every file put back at once, each by its path while they are few, and a
/// committed glob keeps the pass while an edit to a file it matches still counts.
#[test]
fn files_a_run_generates_again_are_named_in_one_line_and_a_glob_keeps_the_pass() {
    let project = generates("");
    for _ in 0..2 {
        let report = project.fresh("the suite generates the files on each run");
        let why = why(&report);
        assert!(!why.contains("was stored"), "{report}");
        assert!(
            why.contains("and 3 more files were written during the command"),
            "{report}"
        );
        let line = "[target.t]\nrewrites = [\"gen/one/d.d.ts\", \"gen/types/a.d.ts\", \
                    \"gen/types/b.d.ts\", \"gen/types/c.d.ts\"]\n";
        assert!(why.contains(line), "{report}");
        assert!(
            why.contains("A glob such as `gen/one/**` is accepted too"),
            "{report}"
        );
    }
    let globbed = format!("include = ['gen/**']\n{COMMAND}rewrites = ['gen/**']\n");
    project.configure(&globbed);
    let report = project.fresh_once("the committed glob");
    assert!(why(&report).contains("was stored"), "{report}");
    project.write("gen/types/b.d.ts", "edited");
    project.fresh_once("an edit to a file that the glob matches");
    // A file the glob does not match, changed and put back during the run, stores no pass.
    project.write("data/input.txt", "three");
    let report = project.run_held(|project| {
        project.write("data/input.txt", "two");
        project.write("data/input.txt", "three");
    });
    put_back_unstored(&report);
}

/// Two files written again beside a tracked file that the run leaves alone are each named by their
/// path, never by a glob of their folder, which would declare the tracked file too.
#[test]
fn files_put_back_beside_a_tracked_file_are_named_exactly() {
    let project = Project::command(COMMAND);
    for path in ["seeds/a_seed", "seeds/b_seed", "seeds/kept.txt"] {
        project.write(path, "kept");
    }
    let again = format!("for f in seeds/a_seed seeds/b_seed; do {REWRITE_ONE} done\n");
    project.write("note", &format!("{NOTE}{again}"));
    commit(project.root(), "a suite that writes two seeds again");
    let report = project.fresh("the suite writes the seeds again");
    let why = why(&report);
    let line = "[target.t]\nrewrites = [\"seeds/a_seed\", \"seeds/b_seed\"]\n";
    assert!(why.contains(line), "{report}");
    assert!(!why.contains("seeds/*"), "{report}");
    assert!(!why.contains("seeds/**"), "{report}");
}

/// An outside writer that puts an included ignored file back looks the same on every run.
#[test]
fn an_included_ignored_file_put_back_on_each_run_stores_no_pass() {
    let project = Project::command(&format!("include = ['dist/**']\n{COMMAND}"));
    project.write(".gitignore", "dist/\n");
    project.write("dist/app.js", "one");
    commit(project.root(), "what is ignored");
    project.fresh_once("the first run");
    project.write("data/input.txt", "two");
    for _ in 0..3 {
        let before = project.ran();
        let report = project.run_held(|project| {
            project.write("dist/app.js", "two");
            project.write("dist/app.js", "one");
        });
        assert_eq!(project.ran(), before + 1, "{report}");
        assert!(why(&report).contains("`dist/app.js`"), "{report}");
        assert!(!why(&report).contains("was stored"), "{report}");
    }
    project.fresh("no run stored a pass");
}

/// A test that reads an ignored file twice, while another program writes other bytes there
/// between the reads and puts the first ones back after them. The pass holds only for the other
/// bytes, which the file no longer holds.
#[cfg(target_os = "linux")]
#[test]
fn an_omitted_ignored_file_changed_and_put_back_between_two_reads_stores_no_pass() {
    let script = "set -eu\necho run >> 'GIT/ran'\ntest \"$(cat data/notes.md)\" = A\n\
                  if [ -e 'GIT/hold' ]; then : > 'GIT/ready'\n\
                  while [ ! -e 'GIT/release' ]; do sleep 0.05; done; fi\n\
                  seen=$(cat data/notes.md)\n\
                  if [ -e 'GIT/hold' ]; then : > 'GIT/read'\n\
                  while [ ! -e 'GIT/restored' ]; do sleep 0.05; done; fi\n\
                  test \"$seen\" = B\n";
    // The boundary's lane holds `data/`, so the ignored file lies in the target's reach.
    let lane = "[boundary.fixture]\npaths = ['note', 'data/**']\n";
    for boundary in ["", lane] {
        let config = COMMAND.replace("[target.t]\n", "[target.t]\nboundary = 'fixture'\n");
        let config = match boundary {
            "" => COMMAND.to_owned(),
            lane => format!("{lane}{config}"),
        };
        let project = Project::command(&config);
        project.write(".gitignore", "/target\n/data/notes.md\n");
        project.write("data/notes.md", "A");
        project.write("note", script);
        commit(project.root(), "a test that reads an ignored file twice");
        let report = project.run_held(|project| {
            project.write("data/notes.md", "B");
            project.write(".git/release", "");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !project.git.join("read").is_file() {
                assert!(
                    std::time::Instant::now() < until,
                    "the second read never came"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            project.write("data/notes.md", "A");
            project.write(".git/restored", "");
        });
        assert!(!why(&report).contains("was stored"), "{boundary}: {report}");
        for mark in ["read", "restored"] {
            fs::remove_file(project.git.join(mark)).expect("removed");
        }
        let before = project.ran();
        let out = project
            .sample
            .kept_command()
            .args(["run", "--json", "t"])
            .output();
        let (report, exit) = document(&out.expect("the binary runs"));
        assert_eq!(project.ran(), before + 1, "{boundary}: {report}");
        assert_eq!(exit, 1, "{boundary}: {report}");
    }
}

#[test]
fn protected_ignored_rewrite_has_no_config_line_in_the_saved_reason() {
    let project = Project::command(COMMAND);
    let token = "hidden-rewrite-427";
    project.write(".gitignore", "/target\n/gen/\n");
    project.write(&format!("gen/{token}.txt"), "same");
    project.write(
        "note",
        &format!("{NOTE}for file in gen/*.txt; do printf same > \"$file\"; done\n"),
    );
    commit(project.root(), "a protected rewrite");
    let out = project
        .sample
        .kept_command()
        .env("GITHUB_TOKEN", token)
        .args(["run", "--json", "t"])
        .output()
        .unwrap();
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0);
    assert!(!doc.to_string().contains(token));
    let reason = why(&doc);
    assert!(reason.contains("protected"), "{reason}");
    assert!(
        !reason.contains("rewrites =") && !reason.contains(".fastignore"),
        "{reason}"
    );
}
