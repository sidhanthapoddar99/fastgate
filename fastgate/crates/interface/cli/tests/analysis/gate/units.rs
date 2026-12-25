//! A gate whose config has no lint or type check, one that leaves a rung out on purpose, and a gate
//! with nothing to check.

use super::{APP, PASSES, SCRIPTS, app_with, code, conforms, fixture, gate, guard_off, statuses};
use crate::common::{Sample, commit, stderr, stdout};
use serde_json::json;
use std::fs;

const BOTH: &str = "gate: { without: [lint, typecheck] }\n";
const LINT: &str = "gate: { without: [lint] }\n";

/// The gate fixture without its type check, and with its lint when `lint` says so. `main` is the
/// project's main file.
fn with_lint(lint: bool, main: &str) -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    sample.write(APP, &(app_with(PASSES) + "typecheck: false\n"));
    if !lint {
        fs::remove_file(root.join(SCRIPTS)).unwrap();
    }
    sample.write(".fastgate/fastgate.yaml", main);
    commit(root, "keep some checks");
    sample
}

#[test]
fn a_gate_without_native_checks_passes_on_its_tests_and_names_the_missing_rungs() {
    if guard_off() {
        return;
    }
    let sample = with_lint(false, "");
    let doc = gate(&sample, &["--all"], 0);
    conforms(&sample, &["gate"], &doc);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "passed", "passed"]);
    assert_eq!(doc["rungs_without_unit"], json!(["lint", "typecheck"]));
    for rung in 0..2 {
        let details = &doc["rungs"][rung]["details"];
        assert!(
            details["left_out"].is_null(),
            "nobody wrote so: {details:#}"
        );
    }

    // The tests still decide when they fail.
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "failed", "not-run"]);
}

#[test]
fn one_missing_unit_is_named_alone() {
    if guard_off() {
        return;
    }
    let sample = with_lint(true, "");
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc), ["passed", "no-work", "passed", "passed"]);
    assert_eq!(doc["rungs_without_unit"], json!(["typecheck"]));
}

#[test]
fn a_rung_left_out_on_purpose_passes_and_the_verdict_says_so() {
    if guard_off() {
        return;
    }
    let sample = with_lint(false, BOTH);
    let doc = gate(&sample, &["--all"], 0);
    conforms(&sample, &["gate"], &doc);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "passed", "passed"]);
    assert_eq!(doc["rungs_without_unit"], json!(["lint", "typecheck"]));
    for rung in 0..2 {
        let details = &doc["rungs"][rung]["details"];
        assert_eq!(details["left_out"], true, "{details}");
        assert!(
            details["diagnostics"].as_array().is_none_or(Vec::is_empty),
            "{details}"
        );
    }

    // One rung left out on purpose says nothing of the other.
    let sample = with_lint(false, LINT);
    let doc = gate(&sample, &["--all"], 0);
    let left_out = [0, 1].map(|rung| doc["rungs"][rung]["details"]["left_out"] == true);
    assert_eq!(left_out, [true, false], "{doc:#}");
}

#[test]
fn a_rung_left_out_must_have_no_unit() {
    let sample = with_lint(true, LINT);
    let out = sample.run(&["gate", "--all"]);
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert_eq!(code(&out), 2, "{said}");
    assert!(said.contains("FG2013"), "{said}");
    assert!(
        said.contains("has no `lint`, but it has the check `scripts.lint`"),
        "{said}"
    );
}

#[test]
fn a_clean_tree_is_green_and_a_config_with_no_rung_to_run_is_not() {
    if guard_off() {
        return;
    }
    for sample in [fixture(), with_lint(false, BOTH)] {
        let doc = gate(&sample, &["--changed"], 0);
        conforms(&sample, &["gate"], &doc);
        assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);
    }
    let sample = with_lint(false, BOTH);
    let asked = app_with(PASSES) + "    when: asked\ntypecheck: false\n";
    sample.write(APP, &asked);
    commit(sample.dir.path(), "run nothing by itself");
    for mode in ["--changed", "--all"] {
        let doc = gate(&sample, &[mode], 3);
        assert_eq!(statuses(&doc)[..2], ["no-work", "no-work"], "{doc}");
    }
}

#[test]
fn opt_in_only_lint_checks_do_not_claim_none_is_declared() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    sample.write(
        SCRIPTS,
        "paths: [app/lint.py]\ncustom:\n  lint: { type: lint, run: ['true'], reads: [], when: asked }\n",
    );
    commit(root, "opt-in lint only");
    let doc = gate(&sample, &["--all"], 3);
    let cause = doc["rungs"][0]["details"]["diagnostics"][0]["cause"]
        .as_str()
        .unwrap();
    assert!(!cause.contains("declares"), "{cause}");
    assert!(!cause.contains("unit"), "{cause}");
    assert!(cause.contains("opt-in"), "{cause}");
}
