//! Counted ignored files that a fresh run leaves behind. The pass holds them as they were before
//! the run, so the next run counts the new ones and starts the check again; the run that stored
//! the pass says so, with the line that leaves them out.

use super::whole::{CHECK, CUSTOM, NOTE, Project, why};
use crate::common::{commit, target};
use serde_json::Value;

/// A suite that makes `count` new files in the ignored folder `folder` on its first run only,
/// with the given ignore rules.
fn leaves(rules: &str, folder: &str, count: usize) -> Project {
    let project = Project::custom(CUSTOM);
    if !rules.is_empty() {
        project.write(".fastignore", rules);
    }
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
    project.write("gen/existing.txt", "present before the test");
    let report = project.fresh("the first run");
    assert!(why(&report).contains("was stored"), "{report}");
    let said = left(&report);
    assert_eq!(said.len(), 1, "{report}");
    assert!(said[0].contains("`gen/f1.txt` appeared"), "{report}");
    super::whole::assert_hint(said[0], "gen/f1.txt");
    let report = project.fresh("the run after it counts the new file");
    let changed = &target(&report, CHECK)["cache"]["changed"];
    assert_eq!(changed, &serde_json::json!(["ignored files"]), "{report}");
    let diff = &target(&report, CHECK)["cache"]["changed_ignored"];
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
    let out = project.sample.kept_command().args(["run", CHECK]).output();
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
    // Left out by `.fastignore`, and by the names of a tool's cache and of build output.
    let cases = [("/gen/\n", "gen"), ("", "__pycache__"), ("", "out")];
    for (rules, folder) in cases {
        let project = leaves(rules, folder, 1);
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
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/a.txt", "previous");
    project.write("gen/b.txt", "removed");
    commit(project.root(), "count ignored data");
    let first = project.fresh_once("baseline pass");
    project.write("gen/a.txt", "secret contents never shown");
    std::fs::remove_file(project.root().join("gen/b.txt")).unwrap();
    project.write("gen/c.txt", "added");
    let report = project.fresh("ignored files differ");
    let detail = &target(&report, CHECK)["cache"]["changed_ignored"];
    assert_eq!(
        detail,
        &serde_json::json!({
            "origin": first["run_id"], "partial": false, "removed": 1,
            "paths": [
                {"path":"gen/a.txt", "change":"changed"},
                {"path":"gen/c.txt", "change":"added"}
            ]
        })
    );
    let id = report["run_id"].as_str().unwrap();
    for args in [
        vec!["why", CHECK],
        vec!["why", CHECK, "--run", id, "--json"],
    ] {
        let out = project.sample.kept_command().args(&args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success() && !text.contains("gen/b.txt"),
            "{text}"
        );
        assert!(!text.contains("secret contents"), "{text}");
        if args.len() == 2 {
            assert!(
                text.contains("1 ignored file removed") && text.contains("gen/c.txt"),
                "{text}"
            );
            let same = project.reused("replacement pass");
            assert!(
                target(&same, CHECK)["cache"]
                    .get("changed_ignored")
                    .is_none()
            );
        }
    }
}

#[test]
fn a_failed_run_cannot_replace_the_ignored_baseline() {
    let project = Project::custom(CUSTOM);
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
        .args(["run", "--json", CHECK])
        .output()
        .unwrap();
    let (failed, code) = crate::common::document(&output);
    assert_eq!(code, 1, "{failed}");
    std::fs::remove_file(stop).unwrap();
    let retry = project.fresh_once("retry with the same ignored files");
    let cache = &target(&retry, CHECK)["cache"];
    assert!(cache.get("changed").is_none(), "{cache}");
    assert_eq!(cache["changed_ignored"]["origin"], first["run_id"]);
    assert_eq!(cache["changed_ignored"]["paths"][0]["path"], "gen/a.txt");
}

#[cfg(target_os = "linux")]
mod evidence;

#[test]
fn a_new_protected_ignored_file_is_counted_without_an_exclusion_hint() {
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/.env.*\n");
    project.write("note", &format!("{NOTE}: > .env.private-fixture\n"));
    commit(project.root(), "create a synthetic ignored entry");
    let report = project.fresh("new ignored file");
    let warning = left(&report);
    assert_eq!(warning.len(), 1);
    assert!(!report.to_string().contains("private-fixture"));
    assert!(warning[0].contains("1 protected ignored file"));
    assert!(!warning[0].contains(".fastignore"));
}

#[test]
fn a_pass_cannot_outlive_an_ignored_folder_that_appeared_during_the_test() {
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("note", &format!("{NOTE}grep -q good gen/value\n"));
    commit(project.root(), "a test that reads an ignored file");
    let first = project.run_held(|p| p.write("gen/value", "good\n"));
    std::fs::remove_dir_all(project.root().join("gen")).expect("remove the generated folder");
    let out = project
        .sample
        .kept_command()
        .args(["run", "--json", CHECK])
        .output()
        .expect("run the check again");
    assert_eq!(out.status.code(), Some(1), "{first}");
    assert_eq!(project.ran(), 2);
    assert!(left(&first).iter().any(|line| line.contains("no pass")));
}
