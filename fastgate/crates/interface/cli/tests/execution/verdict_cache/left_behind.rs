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
    let diff = &target(&report, "t")["cache"]["changed_ignored"];
    assert!(
        diff["paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "gen/f1.txt" && entry["change"] == "added"),
        "{diff}"
    );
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

#[test]
fn ignored_paths_are_compared_with_the_pass_and_frozen_for_why() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/a.txt", "previous");
    project.write("gen/b.txt", "removed");
    commit(project.root(), "count ignored data");
    let first = project.fresh_once("baseline pass");
    project.write("gen/a.txt", "secret contents never shown");
    std::fs::remove_file(project.root().join("gen/b.txt")).unwrap();
    project.write("gen/c.txt", "added");
    let report = project.fresh("ignored files differ");
    let detail = &target(&report, "t")["cache"]["changed_ignored"];
    assert_eq!(
        detail,
        &serde_json::json!({
            "origin": first["run_id"], "partial": false,
            "paths": [
                {"path":"gen/a.txt", "change":"changed"},
                {"path":"gen/b.txt", "change":"removed"},
                {"path":"gen/c.txt", "change":"added"}
            ]
        })
    );
    let id = report["run_id"].as_str().unwrap();
    for args in [vec!["why", "t"], vec!["why", "t", "--run", id, "--json"]] {
        let out = project.sample.kept_command().args(&args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success() && text.contains("gen/b.txt"), "{text}");
        assert!(!text.contains("secret contents"), "{text}");
        if args.len() == 2 {
            assert!(
                text.contains("removed") && text.contains("gen/c.txt"),
                "{text}"
            );
            let same = project.reused("replacement pass");
            assert!(target(&same, "t")["cache"].get("changed_ignored").is_none());
        }
    }
}

#[test]
fn a_failed_run_cannot_replace_the_ignored_baseline() {
    let project = Project::command(COMMAND);
    project.write("note", &format!("{NOTE}test ! -f 'GIT/stop'\n"));
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/a.txt", "old");
    commit(project.root(), "one failed attempt");
    let first = project.fresh("baseline");
    project.write("gen/a.txt", "new");
    let stop = project.git.join("stop");
    std::fs::write(&stop, "").unwrap();
    let output = project
        .sample
        .kept_command()
        .args(["run", "--json", "t"])
        .output()
        .unwrap();
    let (failed, code) = crate::common::document(&output);
    assert_eq!(code, 1, "{failed}");
    std::fs::remove_file(stop).unwrap();
    let retry = project.fresh_once("retry with the same ignored files");
    let cache = &target(&retry, "t")["cache"];
    assert!(cache.get("changed").is_none(), "{cache}");
    assert_eq!(cache["changed_ignored"]["origin"], first["run_id"]);
    assert_eq!(cache["changed_ignored"]["paths"][0]["path"], "gen/a.txt");
}

#[cfg(target_os = "linux")]
#[test]
fn losing_the_indexes_costs_detail_only_and_a_repeat_hit_writes_no_trace() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/a.txt", "old");
    commit(project.root(), "ignored data");
    let first = project.fresh("baseline");
    let cache = project.sample.home.path().join("fastgate/cache");
    let indexes = || {
        super::check_reads::files(&cache)
            .into_keys()
            .filter(|name| name.ends_with(".idx"))
            .collect::<Vec<_>>()
    };
    let saved = indexes();
    assert!(!saved.is_empty());
    for name in &saved {
        std::fs::remove_file(cache.join(name)).unwrap();
    }
    project.reused("trace eviction cannot invalidate the pass");
    assert!(
        indexes().len() < saved.len(),
        "a hit wrote the comparison trace"
    );
    project.write("gen/a.txt", "changed");
    let report = project.fresh_once("eviction cannot hide an edit");
    let detail = &target(&report, "t")["cache"]["changed_ignored"];
    assert_eq!(
        detail,
        &serde_json::json!({
            "origin": first["run_id"], "partial": true, "paths": []
        })
    );
}
