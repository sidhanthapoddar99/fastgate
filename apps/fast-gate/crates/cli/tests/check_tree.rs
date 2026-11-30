//! The selection half of `fast-gate check`: names, globs and the rules against the tracked files.

use crate::common;
use crate::common::{Sample, code};
use std::fs;

fn with_config(config: &str) -> Sample {
    let s = Sample::new();
    fs::write(s.dir.path().join("fast-gate.toml"), config).expect("config");
    s
}

const TARGET: &str = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";

fn codes(doc: &serde_json::Value) -> Vec<String> {
    doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .map(|d| d["code"].as_str().expect("a code").to_owned())
        .collect()
}

#[test]
fn an_unknown_owner_exits_2() {
    let s = with_config(&format!(
        "[[rule]]\npaths = [\"src/**\"]\nowner = \"ghost\"\n\n{TARGET}"
    ));
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 2, "{doc:#}");
    assert_eq!(codes(&doc), ["FG4002"]);
}

#[test]
fn a_glob_that_cannot_mean_what_it_says_exits_2() {
    let s = with_config(&format!(
        "[[rule]]\npaths = [\"src**\"]\nowner = \"t\"\n\n{TARGET}"
    ));
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 2, "{doc:#}");
    assert_eq!(codes(&doc), ["FG4001"]);
}

#[test]
fn the_rules_are_measured_against_the_tracked_files() {
    let s = with_config(&format!(
        "[[rule]]\npaths = [\"gone/**\"]\nowner = \"t\"\n\n[[rule]]\npaths = [\"**\"]\nowner = \"t\"\n\n\
         [[rule]]\npaths = [\"fast-gate.toml\"]\nignore = true\n\n{TARGET}"
    ));
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 0, "warnings only: {doc:#}");
    let mut found = codes(&doc);
    found.sort();
    assert_eq!(found, ["FG4010", "FG4011"], "{doc:#}");
}

#[test]
fn outside_git_the_tree_half_could_not_run_and_never_passes() {
    let s = with_config(TARGET);
    fs::remove_dir_all(s.dir.path().join(".git")).expect("no git");
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 2, "{doc:#}");
    assert_eq!(codes(&doc), ["FG3001"]);
}

#[test]
fn check_warns_for_the_local_file_in_a_linked_worktree_index() {
    let sample = with_config(TARGET);
    let temp = tempfile::tempdir().expect("fixture");
    let checkout = temp.path().join("linked");
    common::git(
        sample.dir.path(),
        &[
            "worktree",
            "add",
            "--detach",
            checkout.to_str().expect("checkout path"),
            "HEAD",
        ],
    );
    fs::write(
        checkout.join("fast-gate.local.toml"),
        "[defaults]\nbudget = \"4s\"\n",
    )
    .expect("local config");
    let check = || {
        let out = sample.run_in(&checkout, &["check", "--json"], &[]);
        assert_eq!(code(&out), 0, "warnings allowed");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("check document");
        codes(&doc)
    };
    assert!(!check().iter().any(|code| code == "FG2026"));
    common::git(&checkout, &["add", "-f", "--", "fast-gate.local.toml"]);
    assert!(check().iter().any(|code| code == "FG2026"));
}
