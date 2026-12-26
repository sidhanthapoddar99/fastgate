//! Table-driven contract check: whenever an edit moves a check's cache key, changed-only
//! selection (`fastgate plan --changed HEAD`) must reach that check (`key moved => selected`),
//! except for explicitly documented by-design exclusions.

mod fixture;
mod rows;

use crate::common::{Sample, code};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use tempfile::TempDir;

/// What a clean tree picks: the one target whose `reads` name an ignored folder by a glob.
const ALWAYS: [&str; 1] = ["app.ign_glob"];

pub(super) struct Row {
    pub(super) name: &'static str,
    pub(super) target: &'static str,
    pub(super) by_design_unselected: Option<&'static str>,
    pub(super) edit: fn(&Path),
    pub(super) revert: fn(&Path),
}

fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    fs::set_permissions(dst, fs::metadata(src).unwrap().permissions()).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "resources" || name == "logs" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            copy_tree(&from, &to);
        } else if ty.is_symlink() {
            symlink(fs::read_link(&from).unwrap(), &to).unwrap();
        } else {
            fs::copy(&from, &to).unwrap();
            fs::set_permissions(&to, fs::metadata(&from).unwrap().permissions()).unwrap();
        }
    }
}

fn reset_dir(src: &Path, dst: &Path) {
    for entry in fs::read_dir(dst).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            fs::remove_dir_all(&path).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
    }
    copy_tree(src, dst);
}

/// The targets that a changed-only `command` picks.
fn picked(sample: &Sample, command: &str) -> (Vec<String>, Value) {
    let (doc, out) = sample.json(&[command, "--changed", "HEAD"]);
    let exit = code(&out);
    assert_eq!(exit, 0, "{command} failed (exit {exit}): {doc:#}");
    let names = doc["targets"]
        .as_array()
        .map(|targets| {
            targets
                .iter()
                .filter_map(|t| t["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    (names, doc)
}

fn run_key_moved(sample: &Sample, target: &str) -> (bool, Value) {
    let (doc, out) = sample.json(&["run", target]);
    let exit = code(&out);
    assert_eq!(exit, 0, "run {target} failed (exit {exit}): {doc:#}");
    let state = doc["targets"][0]["cache"]["state"]
        .as_str()
        .unwrap_or_default();
    (state != "reused", doc)
}

/// Takes the reverted files into the passes of `home_backup`, and gives what a changed-only run
/// picks then. A run reads an ignored file that was written again and finds its old content. A plan
/// reads none and counts it as changed, so the next row would find its target picked already.
fn settle(sample: &Sample, home_backup: &Path) -> Vec<String> {
    reset_dir(home_backup, sample.home.path());
    let (names, _) = picked(sample, "run");
    reset_dir(sample.home.path(), home_backup);
    names
}

fn check_row(sample: &Sample, home_backup: &Path, row: &Row) -> Option<String> {
    let root = sample.dir.path();
    reset_dir(home_backup, sample.home.path());
    (row.edit)(root);
    let (names, plan_doc) = picked(sample, "plan");
    let selected = names.iter().any(|name| name == row.target);
    let (key_moved, run_doc) = run_key_moved(sample, row.target);
    (row.revert)(root);
    let clean = settle(sample, home_backup);
    if clean != ALWAYS {
        return Some(format!("{}: its revert leaves {clean:?} picked", row.name));
    }
    let cache_why = run_doc["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    if let Some(reason) = row.by_design_unselected {
        if !key_moved {
            return Some(format!(
                "{}: expected by-design row to move key ({reason})",
                row.name
            ));
        }
        if selected {
            return Some(format!(
                "{}: marked by-design unselected ({reason}), yet plan selected it: {plan_doc}",
                row.name
            ));
        }
    } else if key_moved && !selected {
        return Some(format!(
            "{}: key moved but not selected\n  cache.why={cache_why}\n  plan={plan_doc}",
            row.name
        ));
    } else if !key_moved {
        return Some(format!(
            "{}: edit did not move key (selected={selected}, cache.why={cache_why})",
            row.name
        ));
    }
    None
}

#[test]
fn every_counted_file_that_moves_the_key_is_selected() {
    let sample = fixture::build();
    for target in fixture::TARGETS {
        let (moved, doc) = run_key_moved(&sample, target);
        assert!(moved, "initial run of {target} must be fresh: {doc:#}");
        let (moved_again, doc_again) = run_key_moved(&sample, target);
        assert!(
            !moved_again,
            "unchanged run of {target} must reuse pass: {doc_again:#}"
        );
    }

    let (clean, clean_doc) = picked(&sample, "plan");
    assert_eq!(clean, ALWAYS, "clean plan: {clean_doc:#}");

    let home_backup = TempDir::new().unwrap();
    copy_tree(sample.home.path(), home_backup.path());

    let failures: Vec<String> = rows::ALL
        .iter()
        .filter_map(|row| check_row(&sample, home_backup.path(), row))
        .collect();
    assert!(
        failures.is_empty(),
        "key-vs-selection mismatches ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );

    reset_dir(home_backup.path(), sample.home.path());
    let (after, after_doc) = picked(&sample, "plan");
    assert_eq!(after, ALWAYS, "post-loop clean plan: {after_doc:#}");
}
