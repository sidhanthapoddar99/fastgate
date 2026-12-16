//! Counted ignored files that a fresh run leaves behind. The pass holds them as they were before
//! the run, so the next run counts the new ones and starts the target again; the run that stored
//! the pass says so, with the line that leaves them out.

use super::whole::{COMMAND, NOTE, Project, why};
use crate::common::{commit, target};
use serde_json::Value;

/// A suite that makes `count` new files in the ignored folder `folder` on its first run only,
/// with `before` ahead of its target's table.
fn leaves(before: &str, folder: &str, count: usize) -> Project {
    let project = Project::command(&format!("{before}{COMMAND}"));
    project.write(".gitignore", &format!("/target\n/{folder}/\n"));
    let make = format!(
        "if [ ! -e {folder}/f1.txt ]; then mkdir -p {folder}; i=1; while [ $i -le {count} ]; do \
         echo made > {folder}/f$i.txt; i=$((i+1)); done; fi\n"
    );
    project.write("note", &format!("{NOTE}{make}"));
    commit(project.root(), "a suite that leaves files behind");
    project
}

/// The causes of the warnings that a run left ignored files behind.
pub(super) fn left(report: &Value) -> Vec<&str> {
    let diagnostics = report["diagnostics"].as_array().into_iter().flatten();
    let left = diagnostics.filter(|item| item["code"] == "FG6042");
    left.filter_map(|item| item["cause"].as_str()).collect()
}

#[test]
fn a_run_that_leaves_a_counted_ignored_file_says_so_and_the_next_run_counts_it() {
    let project = leaves("", "gen", 1);
    let report = project.fresh("the first run");
    assert!(why(&report).contains("was stored"), "{report}");
    let said = left(&report);
    assert_eq!(said.len(), 1, "{report}");
    assert!(said[0].contains("`gen/f1.txt` appeared"), "{report}");
    assert!(
        said[0].contains("add `gen` to `[cache] exclude`"),
        "{report}"
    );
    let report = project.fresh("the run after it counts the new file");
    let changed = &target(&report, "t")["cache"]["changed"];
    assert_eq!(changed, &serde_json::json!(["ignored files"]), "{report}");
    assert!(left(&report).is_empty(), "nothing appeared: {report}");
    project.reused("the third run");

    let project = leaves("", "gen", 1);
    let out = project.sample.kept_command().args(["run", "t"]).output();
    let out = out.expect("the binary runs");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("FG6042"), "{text}");
    assert!(text.contains("`gen/f1.txt` appeared"), "{text}");
}

#[test]
fn files_left_where_no_look_counts_them_say_nothing() {
    // Left out by `[cache] exclude`, and by the names of a tool's cache and of build output.
    let cases = [
        ("[cache]\nexclude = ['gen']\n", "gen"),
        ("", "__pycache__"),
        ("", "out"),
    ];
    for (before, folder) in cases {
        let project = leaves(before, folder, 1);
        let report = project.fresh("the first run");
        assert!(left(&report).is_empty(), "{folder}: {report}");
        project.reused(folder);
    }
}

#[test]
fn many_files_left_behind_are_named_up_to_a_bound_and_counted() {
    let project = leaves("", "gen", 70);
    let report = project.fresh("the first run");
    let said = left(&report);
    assert_eq!(said.len(), 1, "{report}");
    assert!(said[0].contains("and 65 more files appeared"), "{report}");
}
