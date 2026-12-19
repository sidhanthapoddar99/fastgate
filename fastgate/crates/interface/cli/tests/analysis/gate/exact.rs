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
    gate(&sample, &["--all", "--exact", &head(root)], 0);
}
