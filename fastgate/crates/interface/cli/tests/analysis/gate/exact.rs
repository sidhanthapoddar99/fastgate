//! `--exact <commit>`: the gate checks a checkout only while it is exactly that commit.

use super::worker::WAITS;
use super::{APP, PASSES, app_with, fixture, gate, guard_off, statuses};
use crate::common::busy::{piped, until_output};
use crate::common::{assert_json_exit, commit, git_command};
use fastgate_store::checkout_lock::{self, Use};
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
    let doc = gate(&sample, &["--exact", &first], 0);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "passed"]);

    // An untracked file is not part of the commit.
    fs::write(root.join("app/new.py"), "value = 2\n").unwrap();
    let doc = gate(&sample, &["--exact", &first], 3);
    let cause = refused(&doc);
    assert!(cause.contains("uncommitted or untracked files"), "{doc:#}");
    assert!(cause.contains("app/new.py"), "{doc:#}");

    // Once committed, the checkout is another commit.
    commit(root, "a second commit");
    let doc = gate(&sample, &["--exact", &first], 3);
    assert!(
        refused(&doc).contains(&format!("the checkout is at {}", head(root))),
        "{doc:#}"
    );
    let doc = gate(&sample, &["--exact", &head(root)], 0);
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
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
    let doc = gate(&sample, &["--exact", &first], 3);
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
    let touches = format!("{PASSES} && echo again >> notes.log");
    sample.write(APP, &app_with(&touches));
    commit(root, "a test that writes a tracked file");
    let doc = gate(&sample, &["--exact", &head(root)], 3);
    assert!(refused(&doc).contains("after the checks ran"), "{doc:#}");
    assert!(doc.get("exact").is_none(), "{doc:#}");
    // A test that only reads passes, and the report names the commit it checked.
    git_command(root, &["checkout", "--", "notes.log"])
        .status()
        .unwrap();
    sample.write(APP, &app_with(PASSES));
    commit(root, "back to a test that only reads");
    let doc = gate(&sample, &["--exact", &head(root)], 0);
    assert_eq!(doc["exact"], head(root), "{doc:#}");
}

/// The supervisor checks the commit only once it holds the checkout's lock, so what another run
/// changes before it ends counts.
#[test]
fn the_commit_is_checked_under_the_checkout_lock() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let first = head(root);
    let held = checkout_lock::take(&root.join(".git"), Use::Shared, || ()).expect("the checkout");
    let mut second = piped(sample.command().args(["run", "--json", "--exact", &first]));
    let mut said = second.stderr.take().unwrap();
    until_output(&mut second, &mut said, "the wait", |said| {
        String::from_utf8_lossy(said).contains(WAITS)
    });
    fs::write(root.join("app/new.py"), "value = 2\n").unwrap();
    drop(held);
    let doc = assert_json_exit(&second.wait_with_output().unwrap(), 3);
    let cause = refused(&doc);
    assert!(cause.contains("uncommitted or untracked files"), "{doc:#}");
}
