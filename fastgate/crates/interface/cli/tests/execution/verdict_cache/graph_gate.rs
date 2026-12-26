//! Whole-commit gate answers under `decide`, including `always_runs` checks and tests.

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_json_exit, commit};
use serde_json::Value;
use std::fs;
use std::path::Path;

fn count_runs(outside: &Path, name: &str) -> usize {
    fs::read_to_string(outside.join(name)).map_or(0, |text| text.lines().count())
}

#[test]
fn gate_whole_commit_including_always_runs_is_answered_by_the_graph() {
    let outside = tempfile::tempdir().expect("outside dir");
    let at = outside.path().display().to_string();
    let boundary = format!(
        concat!(
            "language: rust\n",
            "paths: ['alpha/**', Cargo.toml, Cargo.lock]\n",
            "format: false\n",
            "custom:\n",
            "  always_check: {{ type: check, reuse: false, run: [/bin/sh, -c, 'echo ran >> {at}/check'] }}\n",
            "  always_test: {{ type: test, run: [/bin/sh, -c, 'echo ran >> {at}/test'] }}\n",
        ),
        at = at,
    );
    let sample = Sample::with_config(&[("boundaries/all.yaml", &boundary)]);
    sample.write(".gitignore", "target/\nprivate/\n");
    sample.write("private/list.txt", "one\n");
    write_workspace(sample.dir.path(), &[("alpha", "", "#[test]\nfn ok() {}\n")]);
    generate_lockfile(sample.dir.path());
    commit(sample.dir.path(), "gate whole commit with always_runs");

    let gate = || -> Value {
        assert_json_exit(
            &sample
                .kept_command()
                .env("FG_TEST_COLD_MEMORY_MIB", "2048")
                .args(["gate", "--all", "--json"])
                .output()
                .expect("gate"),
            0,
        )
    };
    let runs = || {
        [
            count_runs(outside.path(), "check"),
            count_runs(outside.path(), "test"),
        ]
    };

    // Prime twice so build-generated ignored files settle before the second gate writes its passes.
    gate();
    gate();
    let primed = runs();

    let reused = gate();
    assert_eq!(
        runs(),
        primed,
        "graph alone must reuse always_runs in a whole gate: {reused:#}"
    );
    assert!(
        reused["lease"].is_null(),
        "whole gate reused from graph must take no lease: {reused:#}"
    );
    assert!(
        !reused["always_run_reused"].is_null(),
        "gate must report reused always_runs targets: {reused:#}"
    );

    sample.write("private/list.txt", "two\n");
    gate();
    let after_edit = runs();
    assert_eq!(
        after_edit,
        primed.map(|n| n + 1),
        "editing an ignored file must invalidate always_runs in the graph"
    );
    fs::remove_dir_all(sample.home.path().join("fastgate/run-graphs")).expect("drop graph");
    let fresh = gate();
    assert_eq!(
        runs(),
        after_edit.map(|n| n + 1),
        "missing graph must run always_runs fresh: {fresh:#}"
    );

    // 3. Ordinary `fastgate run` still runs always_runs fresh (only a whole gate reuses it).
    let before_run = runs();
    assert_json_exit(
        &sample
            .kept_command()
            .args(["run", "--json", "all.always_test"])
            .output()
            .expect("run"),
        0,
    );
    assert_eq!(
        runs()[1],
        before_run[1] + 1,
        "plain run must not reuse always_test"
    );
}
