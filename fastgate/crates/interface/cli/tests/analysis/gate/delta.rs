//! A gate over a Git delta requires a ref Git knows and a merge base with it.

mod chain;

use super::{Sample, code, fixture, gate, statuses};
use crate::common::{LIGHT_JOBS, git, git_command};
use serde_json::Value;
use std::fs;

const ENV: [(&str, &str); 1] = [LIGHT_JOBS];

#[test]
fn an_unresolved_ref_exits_3_before_any_rung() {
    let sample = fixture();
    let doc = gate(&sample, &["--delta", "no-such-ref"], 3);
    assert_eq!(statuses(&doc), ["not-run"; 4], "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3002", "{doc}");
}

/// A depth-1 clone of the fixture whose `origin/side` forked below the cut, so the clone holds no
/// commit the side branch and `main` share.
fn shallow_clone(sample: &Sample) -> tempfile::TempDir {
    let root = sample.dir.path();
    git(root, &["checkout", "-qb", "side", "HEAD~1"]);
    fs::write(root.join("side.txt"), "side\n").unwrap();
    git(root, &["add", "side.txt"]);
    git(root, &["commit", "-qm", "side"]);
    git(root, &["checkout", "-q", "main"]);
    let parent = tempfile::tempdir().unwrap();
    let url = format!("file://{}", root.display());
    let args = [
        "clone",
        "-q",
        "--depth=1",
        "--no-single-branch",
        &url,
        "clone",
    ];
    assert!(
        git_command(parent.path(), &args)
            .status()
            .unwrap()
            .success()
    );
    parent
}

#[test]
fn a_shallow_clone_without_the_merge_base_exits_3_with_the_command_that_deepens_it() {
    let sample = fixture();
    let parent = shallow_clone(&sample);
    let clone = parent.path().join("clone");
    let words = ["gate", "--delta", "origin/side", "--json"];
    let out = sample.run_in(&clone, &words, &ENV);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(statuses(&doc), ["not-run"; 4], "{doc}");
    let diagnostic = &doc["diagnostics"][0];
    assert_eq!(diagnostic["code"], "FG3012", "{doc}");
    assert_eq!(diagnostic["next"], "git fetch --unshallow", "{doc}");
    assert!(
        diagnostic.to_string().contains("git fetch --deepen=<n>"),
        "{doc}"
    );
    git(&clone, &["fetch", "-q", "--unshallow"]);
    let out = sample.run_in(
        &clone,
        &["plan", "--changed", "origin/side", "--json"],
        &ENV,
    );
    assert_eq!(
        code(&out),
        0,
        "the full history has the merge base: {out:?}"
    );
}
