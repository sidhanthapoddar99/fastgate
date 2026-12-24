//! `--exact <commit>`: the gate checks a checkout only while it is exactly that commit.

use super::{fixture, gate, guard_off, statuses};
use crate::common::{commit, git_command};
use std::fs;
use std::path::Path;

fn head(root: &Path) -> String {
    let out = git_command(root, &["rev-parse", "HEAD"]).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn refused(doc: &serde_json::Value) -> String {
    doc["diagnostics"][0]["cause"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_named_commit_alone_is_gated() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let first = head(root);
    let doc = gate(&sample, &["--all", "--exact", &first], 0);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "passed"]);

    // An untracked file is not part of the commit.
    fs::write(root.join("app/new.py"), "value = 2\n").unwrap();
    let doc = gate(&sample, &["--all", "--exact", &first], 3);
    let cause = refused(&doc);
    assert!(cause.contains("uncommitted or untracked files"), "{doc:#}");
    assert!(cause.contains("app/new.py"), "{doc:#}");

    // Once committed, the checkout is another commit.
    commit(root, "a second commit");
    let doc = gate(&sample, &["--all", "--exact", &first], 3);
    assert!(
        refused(&doc).contains(&format!("the checkout is at {}", head(root))),
        "{doc:#}"
    );
    let doc = gate(&sample, &["--all", "--exact", &head(root)], 0);
    assert!(doc.get("rungs_without_unit").is_none(), "{doc:#}");
}

#[test]
fn an_edit_hidden_by_an_index_flag_is_no_exact_commit() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let first = head(root);
    fs::write(root.join("app/lint.py"), "value = 3\n").unwrap();
    let hide = ["update-index", "--assume-unchanged", "app/lint.py"];
    assert!(git_command(root, &hide).status().unwrap().success());
    let doc = gate(&sample, &["--all", "--exact", &first], 3);
    assert!(
        refused(&doc).contains("cannot be checked as clean"),
        "{doc:#}"
    );
    assert!(doc.get("exact").is_none(), "{doc:#}");
}

#[test]
fn a_check_that_leaves_a_tracked_file_changed_is_no_exact_pass() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    crate::common::write(root, "notes.log", "no part of the gate reads it\n");
    let touched = super::CONFIG.replace(
        r#"test \"$(cat verdict.txt)\" = pass""#,
        r#"test \"$(cat verdict.txt)\" = pass && echo again >> notes.log""#,
    );
    assert_ne!(super::CONFIG, touched, "the test command is in the fixture");
    crate::common::write(root, "fastgate.toml", &touched);
    commit(root, "a test that writes a tracked file");
    let doc = gate(&sample, &["--all", "--exact", &head(root)], 3);
    assert!(refused(&doc).contains("after the gate ran"), "{doc:#}");
    assert!(doc.get("exact").is_none(), "{doc:#}");
    // A test that only reads passes, and the report names the commit it checked.
    git_command(root, &["checkout", "--", "notes.log"])
        .status()
        .unwrap();
    crate::common::write(root, "fastgate.toml", super::CONFIG);
    commit(root, "back to a test that only reads");
    let doc = gate(&sample, &["--all", "--exact", &head(root)], 0);
    assert_eq!(doc["exact"], head(root), "{doc:#}");
}

/// The supervisor checks the commit only once it holds the checkout's lock, so a checkout another
/// gate is using is refused for that, not judged by a tree the other gate may still change.
#[test]
fn the_commit_is_checked_under_the_checkout_lock() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let first = head(root);
    let _held = fastgate_store::checkout_lock::exclusive(&root.join(".git")).unwrap();
    fs::write(root.join("app/new.py"), "value = 2\n").unwrap();
    let doc = gate(&sample, &["--all", "--exact", &first], 3);
    let cause = refused(&doc);
    assert!(cause.contains("could not lock the checkout"), "{doc:#}");
}
