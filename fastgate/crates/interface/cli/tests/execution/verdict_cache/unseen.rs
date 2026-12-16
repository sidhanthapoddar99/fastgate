//! `--changed` and the ignored files a pass counts. Git never lists an ignored file, so an edit to
//! one names no path; a target whose pass counts the file is looked up all the same.

use super::whole::Project;
use crate::common::{commit, document};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// A lane whose boundary names `data/dist/named.json`, whose target reads `data/fixture.log`, and
/// whose test also opens `data/dist/fixture.json`, which nothing names. Git ignores all three.
const LANE: &str = "[boundary.fixture]\npaths = ['note', 'data/**']\ninclude = ['data/dist/named.json']\n\
                    [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\n\
                    reads = ['data/fixture.log']\n";

fn lane() -> Project {
    lane_of(LANE)
}

fn lane_of(config: &str) -> Project {
    let project = Project::command(config);
    project.write(".gitignore", "/target\n/data/dist/\n/data/fixture.log\n");
    for path in [
        "data/dist/named.json",
        "data/dist/fixture.json",
        "data/fixture.log",
    ] {
        project.write(path, "A");
    }
    project.write(
        "note",
        "echo run >> 'GIT/ran'\ncat data/dist/named.json data/fixture.log data/dist/fixture.json\n",
    );
    commit(project.root(), "a lane with ignored files");
    project
}

/// One `run --changed HEAD`, its report and its exit.
fn changed(project: &Project) -> (Value, i32) {
    let out = project
        .sample
        .kept_command()
        .args(["run", "--json", "--changed", "HEAD"])
        .output();
    document(&out.expect("the binary runs"))
}

/// Every note and record the runs kept in the home, by name, so no file is left that says what an
/// earlier pass read.
fn forget_records(folder: &Path) {
    for entry in fs::read_dir(folder).expect("a folder").flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            forget_records(&path);
        } else if name.starts_with("stat-") && name.ends_with(".json") {
            fs::remove_file(&path).expect("removed");
        }
    }
}

#[test]
fn an_edit_to_an_ignored_file_the_pass_counts_selects_the_target() {
    let project = lane();
    project.fresh_once("the first run");
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "nothing changed: {report}");
    for (path, text) in [
        ("data/dist/named.json", "B"),
        ("data/fixture.log", "B"),
        ("data/dist/fixture.json", "B"),
    ] {
        project.write(path, text);
        let before = project.ran();
        let (report, exit) = changed(&project);
        assert_eq!(exit, 0, "{path}: {report}");
        assert_eq!(project.ran(), before + 1, "{path}: {report}");
        let (report, exit) = changed(&project);
        assert_eq!(exit, 3, "{path} is as the new pass counts it: {report}");
    }
}

#[test]
fn a_lost_record_costs_no_failure() {
    let project = lane();
    project.fresh_once("the first run");
    forget_records(project.sample.home.path());
    project.write("data/dist/fixture.json", "B");
    let before = project.ran();
    let (report, exit) = changed(&project);
    assert_eq!(exit, 3, "the committed contract names no change: {report}");
    assert_eq!(project.ran(), before, "{report}");
    let errors = report["diagnostics"].as_array().into_iter().flatten();
    let errors = errors.filter(|item| item["severity"] == "error");
    let codes: Vec<_> = errors.filter_map(|item| item["code"].as_str()).collect();
    assert_eq!(codes, ["FG6026"], "{report}");
}

/// A target whose config names ignored files is looked up though nothing that Git lists changed,
/// because a new file there may count.
#[test]
fn a_target_that_names_ignored_files_is_looked_up_on_every_change_set() {
    let project = lane_of(&format!("{LANE}include-ignored = ['data/dist/**']\n"));
    let out = project
        .sample
        .kept_command()
        .args(["plan", "--json", "--changed", "HEAD"])
        .output();
    let (plan, exit) = document(&out.expect("the binary runs"));
    assert_eq!(exit, 0, "{plan}");
    assert_eq!(plan["targets"][0]["name"], "t", "{plan}");
    assert_eq!(
        plan["targets"][0]["reasons"][0]["kind"], "ignored-declared",
        "{plan}"
    );
}
