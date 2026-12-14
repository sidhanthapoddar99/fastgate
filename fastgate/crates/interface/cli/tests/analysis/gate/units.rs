//! A gate whose config has no lint or typecheck unit, and a gate with nothing to check.

use super::{CONFIG, code, conforms, fixture, gate, git, guard_off, statuses};
use crate::common::{Sample, stderr, stdout};
use std::fs;

/// The gate fixture with `units` of its native checks left in the config.
fn with_units(units: &[&str]) -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let mut tables = CONFIG.split("[target.").map(str::to_owned);
    let mut config = tables.next().unwrap();
    for table in tables {
        let name = table.split(']').next().unwrap();
        if name == "app-tests" || units.contains(&name) {
            config.push_str(&format!("[target.{table}"));
        }
    }
    fs::write(root.join("fastgate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "keep some units"]);
    sample
}

#[test]
fn a_gate_without_units_runs_the_tests_and_names_the_missing_rungs() {
    if guard_off() {
        return;
    }
    let sample = with_units(&[]);
    let doc = gate(&sample, &["--all"], 0);
    conforms(&sample, &["gate"], &doc);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "passed", "passed"]);
    assert_eq!(
        doc["rungs_without_unit"],
        serde_json::json!(["lint", "typecheck"])
    );
    for rung in 0..2 {
        let said = &doc["rungs"][rung]["details"]["diagnostics"][0];
        assert_eq!(
            (&said["code"], &said["severity"]),
            (&"FG9014".into(), &"warning".into())
        );
    }
    let out = sample.run(&["gate", "--all"]);
    let said = stdout(&out);
    assert_eq!(code(&out), 0, "{said}{}", stderr(&out));
    assert!(
        said.contains("fastgate gate passed, without lint and typecheck: the config has no unit there (exit 0)"),
        "{said}"
    );
    assert!(
        said.contains("warning[FG9014]: the config has no typecheck unit"),
        "{said}"
    );

    // The tests still decide.
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "failed", "not-run"]);
}

#[test]
fn one_missing_unit_is_named_alone() {
    if guard_off() {
        return;
    }
    let sample = with_units(&["app-lint"]);
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc), ["passed", "no-work", "passed", "passed"]);
    assert_eq!(doc["rungs_without_unit"], serde_json::json!(["typecheck"]));
    let whole = gate(&fixture(), &["--all"], 0);
    assert!(whole.get("rungs_without_unit").is_none(), "{whole:#}");
}

#[test]
fn a_clean_tree_is_green_and_a_config_with_no_rung_to_run_is_not() {
    if guard_off() {
        return;
    }
    for sample in [fixture(), with_units(&[])] {
        let doc = gate(&sample, &["--changed"], 0);
        conforms(&sample, &["gate"], &doc);
        assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);
    }
    let sample = with_units(&[]);
    let root = sample.dir.path();
    let config = fs::read_to_string(root.join("fastgate.toml")).unwrap();
    let config = config.replace(
        "[target.app-tests]",
        "[target.app-tests]\nselection = 'opt-in'",
    );
    fs::write(root.join("fastgate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "run nothing by itself"]);
    for mode in ["--changed", "--all"] {
        let doc = gate(&sample, &[mode], 3);
        assert_eq!(statuses(&doc)[..2], ["no-work", "no-work"], "{doc}");
    }
}
