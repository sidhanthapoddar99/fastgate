//! A gate whose config has no lint or typecheck unit, one that leaves a rung out on purpose, and a
//! gate with nothing to check.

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
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "keep some units"]);
    sample
}

/// `with_units`, with `[gate] without` naming `rungs`.
fn leaving_out(units: &[&str], rungs: &str) -> Sample {
    let sample = with_units(units);
    let root = sample.dir.path();
    let config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
    let config = format!("[gate]\nwithout = {rungs}\n{config}");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "leave rungs out on purpose"]);
    sample
}

#[test]
fn a_gate_without_units_cannot_pass_and_names_the_missing_rungs() {
    if guard_off() {
        return;
    }
    let sample = with_units(&[]);
    let doc = gate(&sample, &["--all"], 3);
    conforms(&sample, &["gate"], &doc);
    assert_eq!(
        statuses(&doc),
        ["could-not-run", "could-not-run", "passed", "passed"]
    );
    assert_eq!(
        doc["rungs_without_unit"],
        serde_json::json!(["lint", "typecheck"])
    );
    for rung in 0..2 {
        let said = &doc["rungs"][rung]["details"]["diagnostics"][0];
        assert_eq!(
            (&said["code"], &said["severity"]),
            (&"FG9014".into(), &"error".into())
        );
        assert!(
            said["cause"].as_str().unwrap().contains("under `[gate]`"),
            "{said}"
        );
    }
    let out = sample.run(&["gate", "--all"]);
    let said = stdout(&out);
    assert_eq!(code(&out), 3, "{said}{}", stderr(&out));
    assert!(
        said.contains("fastgate gate could not run in full, without lint and typecheck: the config has no unit there (exit 3)"),
        "{said}"
    );

    // The tests still decide when they fail.
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(
        statuses(&doc),
        ["could-not-run", "could-not-run", "failed", "not-run"]
    );
}

#[test]
fn one_missing_unit_is_named_alone() {
    if guard_off() {
        return;
    }
    let sample = with_units(&["app-lint"]);
    let doc = gate(&sample, &["--all"], 3);
    assert_eq!(
        statuses(&doc),
        ["passed", "could-not-run", "passed", "passed"]
    );
    assert_eq!(doc["rungs_without_unit"], serde_json::json!(["typecheck"]));
    let whole = gate(&fixture(), &["--all"], 0);
    assert!(whole.get("rungs_without_unit").is_none(), "{whole:#}");
}

#[test]
fn a_rung_left_out_on_purpose_passes_and_the_verdict_says_so() {
    if guard_off() {
        return;
    }
    let sample = leaving_out(&[], r#"["lint", "typecheck"]"#);
    let doc = gate(&sample, &["--all"], 0);
    conforms(&sample, &["gate"], &doc);
    assert_eq!(statuses(&doc), ["no-work", "no-work", "passed", "passed"]);
    assert_eq!(
        doc["rungs_without_unit"],
        serde_json::json!(["lint", "typecheck"])
    );
    for rung in 0..2 {
        let details = &doc["rungs"][rung]["details"];
        assert_eq!(details["left_out"], true, "{details}");
        assert!(
            details["diagnostics"].as_array().is_none_or(Vec::is_empty),
            "{details}"
        );
    }
    let out = sample.run(&["gate", "--all"]);
    let said = stdout(&out);
    assert_eq!(code(&out), 0, "{said}{}", stderr(&out));
    assert!(
        said.contains("fastgate gate passed, without lint and typecheck: `[gate] without` leaves it out (exit 0)"),
        "{said}"
    );

    // One rung left out on purpose does not excuse the other.
    let sample = leaving_out(&[], r#"["lint"]"#);
    let out = sample.run(&["gate", "--all"]);
    let said = stdout(&out);
    assert_eq!(code(&out), 3, "{said}{}", stderr(&out));
    assert!(
        said.contains(", without typecheck: the config has no unit there, without lint: `[gate] without` leaves it out (exit 3)"),
        "{said}"
    );
}

#[test]
fn a_rung_left_out_must_have_no_unit() {
    let sample = leaving_out(&["app-lint"], r#"["lint"]"#);
    let out = sample.run(&["gate", "--all"]);
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert_eq!(code(&out), 3, "{said}");
    assert!(said.contains("FG2013"), "{said}");
    assert!(
        said.contains("`gate.without` names lint, but the target `app-lint`"),
        "{said}"
    );
}

#[test]
fn a_clean_tree_is_green_and_a_config_with_no_rung_to_run_is_not() {
    if guard_off() {
        return;
    }
    for sample in [fixture(), leaving_out(&[], r#"["lint", "typecheck"]"#)] {
        let doc = gate(&sample, &["--changed"], 0);
        conforms(&sample, &["gate"], &doc);
        assert_eq!(statuses(&doc), ["no-work", "no-work", "no-work", "passed"]);
    }
    let sample = leaving_out(&[], r#"["lint", "typecheck"]"#);
    let root = sample.dir.path();
    let config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
    let config = config.replace(
        "[target.app-tests]",
        "[target.app-tests]\nselection = 'opt-in'",
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(root, &["commit", "-qam", "run nothing by itself"]);
    for mode in ["--changed", "--all"] {
        let doc = gate(&sample, &[mode], 3);
        assert_eq!(statuses(&doc)[..2], ["no-work", "no-work"], "{doc}");
    }
}

/// The gate fixture with a command unit on the lint rung that reads `app/style.txt`.
fn with_lint_command() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!(
        "{CONFIG}\n[target.app-style]\nboundary = 'lane-app-tests'\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"/bin/sh\", \"-c\", \"exit 0\"]\ncache-inputs = \"declared\"\nreads = [\"app/style.txt\"]\n"
    );
    fs::write(root.join("app/style.txt"), "ok\n").unwrap();
    crate::common::write(root, "fastgate.toml", &config);
    crate::common::commit(root, "a command unit on the lint rung");
    sample
}

#[test]
fn a_command_unit_on_a_native_rung_is_refused_not_skipped() {
    if guard_off() {
        return;
    }
    let sample = with_lint_command();
    let refused = |args: &[&str]| {
        let out = sample.run(args);
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert_eq!(code(&out), 3, "{args:?}: {said}");
        assert!(
            said.contains("selected target `app-style` has no native lint or format runner"),
            "{args:?}: {said}"
        );
    };
    refused(&["gate", "--all"]);
    fs::write(sample.dir.path().join("app/style.txt"), "changed\n").unwrap();
    refused(&["gate"]);
    refused(&["lint"]);
}

#[test]
fn a_covered_command_unit_on_a_native_rung_is_still_refused() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!(
        "{CONFIG}\n[target.app-style]\nboundary = 'lane-app-tests'\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"/bin/sh\", \"-c\", \"exit 0\"]\ncache-inputs = \"declared\"\nfollows = [\"app-tests\"]\ncovered-by = [\"app-lint\"]\n"
    );
    crate::common::write(root, "fastgate.toml", &config);
    crate::common::commit(root, "a lint command unit that app-lint covers");
    fs::write(root.join("app/lint.py"), "changed = True\n").unwrap();
    let out = sample.run(&["gate"]);
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert_eq!(code(&out), 3, "{said}");
    assert!(
        said.contains("selected target `app-style` has no native"),
        "{said}"
    );
}
