//! The `--git` names and selections a gate refuses with exit 2, and the branch or commit it cannot
//! answer yet, with exit 3. None of them runs a rung.

use super::super::{Sample, code, guard_off, statuses};
use super::Slotted;
use crate::common::{git, git_command};
use serde_json::Value;
use std::path::Path;

fn cause(doc: &Value) -> &str {
    doc["diagnostics"][0]["cause"].as_str().unwrap_or_default()
}

#[test]
fn a_branch_or_commit_with_a_mode_that_needs_files_is_a_usage_error() {
    let s = Slotted::new(None);
    for (words, flag) in [
        (&["gate", "--git", "main"][..], "--changed"),
        (&["gate", "--git", "main", "--changed"], "--changed"),
        (&["--git", "main"], "--changed"),
        (&["gate", "--git", "commit:HEAD"], "--changed"),
        (
            &["gate", "--git", "branch:work", "--all", "--no-cache"],
            "--no-cache",
        ),
        (
            &["gate", "--git", "main", "--rerun", "--delta", "HEAD~1"],
            "--no-cache",
        ),
        (
            &["gate", "--git", "main", "--delta-git", "HEAD~1"],
            "--delta-git",
        ),
    ] {
        let doc = s.json_in(s.main(), words, &[], 2);
        assert_eq!(doc["diagnostics"][0]["code"], "FG3013", "{words:?}: {doc}");
        assert!(cause(&doc).contains(flag), "{words:?}: {doc}");
    }
}

#[test]
fn a_name_that_is_a_worktree_and_a_branch_or_names_nothing_is_a_usage_error() {
    let s = Slotted::new(None);
    git(s.main(), &["branch", "slot-1"]);
    for (words, id) in [
        (&["gate", "--git", "slot-1", "--all"][..], "FG3009"),
        (&["--git", "slot-1"], "FG3009"),
        (&["gate", "--git", "nothing-here", "--all"], "FG3010"),
    ] {
        let doc = s.json_in(s.main(), words, &[], 2);
        assert_eq!(doc["diagnostics"][0]["code"], id, "{words:?}: {doc}");
    }
    if guard_off() {
        return;
    }
    let doc = s.json_in(
        s.main(),
        &["gate", "--git", "worktree:slot-1", "--changed"],
        &[],
        0,
    );
    assert_eq!(
        doc["root"],
        s.slot.to_str().unwrap(),
        "a prefix settles it: {doc}"
    );
}

/// The document passes the schema `fastgate schema gate` prints.
fn assert_gate_schema(sample: &Sample, doc: &Value) {
    let (schema, out) = sample.json(&["schema", "gate"]);
    assert_eq!(code(&out), 0, "{schema}");
    let validator = jsonschema::validator_for(&schema["schema"]).unwrap();
    let errors: Vec<String> = validator.iter_errors(doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}\n{doc}");
}

fn assert_unanswered(doc: &Value, next: &str) {
    assert_eq!(statuses(doc), ["could-not-run"; 4], "{doc}");
    for rung in doc["rungs"].as_array().unwrap() {
        let why = rung["details"]["why"].as_str().unwrap_or_default();
        assert!(why.contains("no checked-out files"), "{doc}");
    }
    assert!(doc["root"].is_null(), "no checkout is gated: {doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3014", "{doc}");
    assert_eq!(doc["diagnostics"][0]["next"], next, "{doc}");
}

fn head_of(dir: &Path, revision: &str) -> String {
    let out = git_command(dir, &["rev-parse", revision]).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_branch_or_commit_with_all_or_delta_exits_3_with_each_rungs_reason() {
    let s = Slotted::new(None);
    let before = head_of(s.main(), "HEAD");
    let doc = s.json_in(s.main(), &["gate", "--git", "work", "--all"], &[], 3);
    assert_eq!(doc["mode"], "all", "{doc}");
    let slot = s.slot.to_str().unwrap();
    assert_unanswered(&doc, &format!("fastgate gate --git worktree:{slot} --all"));
    assert!(cause(&doc).contains("refs/heads/work"), "{doc}");
    assert_gate_schema(&s.sample, &doc);
    let commit = head_of(s.main(), "HEAD~1");
    let name = format!("commit:{commit}");
    let doc = s.json_in(
        s.main(),
        &["gate", "--git", &name, "--delta", "HEAD~2"],
        &[],
        3,
    );
    assert_eq!(
        (&doc["mode"], &doc["base_ref"]),
        (&"delta".into(), &"HEAD~2".into())
    );
    assert_unanswered(&doc, "git worktree list");
    assert!(cause(&doc).contains(&commit), "{doc}");
    assert_gate_schema(&s.sample, &doc);
    let status = git_command(s.main(), &["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(
        status.stdout.is_empty(),
        "the caller's checkout is untouched"
    );
    assert_eq!(head_of(s.main(), "HEAD"), before);
}
