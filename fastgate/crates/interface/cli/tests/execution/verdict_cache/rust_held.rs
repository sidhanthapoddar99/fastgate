//! Rust held-build placement during `moved` rechecks.

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_reused, commit, target};

/// An ordinary three-package Rust workspace in one group (`alpha`, `beta`, `gamma`) with a second
/// target (`other.t1`, `other.t2`), run with default `run-graph`: reusing one member of the group
/// in the same parallel run as fresh targets must pass and reuse, never fail with
/// `REUSED_PASS_MOVED` (FG6036).
#[test]
fn a_reused_group_member_beside_a_fresh_target_does_not_fail_moved() {
    let rust = concat!(
        "language: rust\n",
        "paths: ['alpha/**', 'beta/**', 'gamma/**', Cargo.toml, Cargo.lock]\n",
        "test:\n",
        "  alpha: { packages: [alpha] }\n",
        "  beta: { packages: [beta] }\n",
        "  gamma: { packages: [gamma] }\n",
    );
    let other = concat!(
        "paths: [other.txt]\n",
        "custom:\n",
        "  t1: { type: test, run: [sh, -c, 'cat other.txt >/dev/null'], reads: [other.txt] }\n",
        "  t2: { type: test, run: [sh, -c, 'cat other.txt >/dev/null'], reads: [other.txt] }\n",
    );
    let sample = Sample::with_config(&[
        ("boundaries/rust.yaml", rust),
        ("boundaries/other.yaml", other),
    ]);
    sample.write(".gitignore", "target\n");
    sample.write("other.txt", "one\n");
    let root = sample.dir.path();
    let test = "#[test]\nfn ok() {}\n";
    write_workspace(
        root,
        &[("alpha", "", test), ("beta", "", test), ("gamma", "", test)],
    );
    generate_lockfile(root);
    commit(root, "three-package group workspace with second target");

    // 1. Warm the shared group build and other targets.
    let (exit, first) = run_targets(
        &sample,
        &[],
        &[
            "rust.alpha",
            "rust.beta",
            "rust.gamma",
            "other.t1",
            "other.t2",
        ],
        &[],
    );
    assert_eq!(exit, 0, "{first}");

    // 2. Edit other.txt so other.t1 + other.t2 run fresh while rust.alpha (one member of the
    // 3-package group) is reused in the same parallel run.
    sample.write("other.txt", "two\n");
    let (exit, mixed) = run_targets(&sample, &[], &["rust.alpha", "other.t1", "other.t2"], &[]);
    assert_eq!(
        exit, 0,
        "reused group member must not fail moved (FG6036): {mixed}"
    );
    assert_reused(&mixed, &["rust.alpha"]);
    assert!(target(&mixed, "other.t1")["reused"].is_null(), "{mixed}");
}
