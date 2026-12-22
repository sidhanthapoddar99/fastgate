//! Command units on the lint, typecheck and check rungs run in the gate, inside its lease, and
//! answer from their stored pass when nothing they read changed.

use super::{CONFIG, code, fixture, gate, guard_off, statuses};
use crate::common::{Sample, commit, stderr, stdout};
use serde_json::Value;
use std::fs;

/// A command unit on `rung`, in a boundary of its own that holds `app/<file>`, that passes while
/// that file says `ok`.
pub(super) fn unit(name: &str, rung: &str, file: &str) -> String {
    unit_at(name, rung, &format!("app/{file}"))
}

/// A command unit on `rung`, in a boundary of its own that holds `path`, that passes while that
/// file says `ok`.
pub(crate) fn unit_at(name: &str, rung: &str, path: &str) -> String {
    format!(
        "\n[boundary.lane-{name}]\npaths = [\"{path}\"]\n[target.{name}]\nboundary = 'lane-{name}'\nrunner = \"command\"\nrung = \"{rung}\"\ncommand = [\"/bin/sh\", \"-c\", \"test \\\"$(cat {path})\\\" = ok\"]\ncache-inputs = \"declared\"\nreads = [\"{path}\"]\n"
    )
}

/// The gate fixture with a command unit on each of the lint, typecheck and check rungs.
pub(super) fn with_command_units() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!(
        "{CONFIG}{}{}{}",
        unit("app-style", "lint", "style.txt"),
        unit("app-shapes", "typecheck", "shapes.txt"),
        unit("app-layout", "check", "layout.txt"),
    );
    for file in ["style.txt", "shapes.txt", "layout.txt"] {
        fs::write(root.join("app").join(file), "ok\n").unwrap();
    }
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "command units on three rungs");
    sample
}

/// The names of the command units a rung's row ran or reused.
pub(super) fn commands(doc: &Value, rung: usize) -> Vec<String> {
    let targets = doc["rungs"][rung]["details"]["commands"]["targets"].as_array();
    targets
        .into_iter()
        .flatten()
        .filter_map(|target| target["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn command_units_run_on_their_rungs_and_fail_them() {
    if guard_off() {
        return;
    }
    let sample = with_command_units();
    let root = sample.dir.path();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "passed"]);
    assert_eq!(commands(&doc, 0), ["app-style"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["app-shapes"], "{doc:#}");
    assert_eq!(commands(&doc, 3), ["app-layout"], "{doc:#}");

    fs::write(root.join("app/style.txt"), "bad\n").unwrap();
    commit(root, "a style the lint command refuses");
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["failed", "not-run", "not-run", "not-run"]);

    fs::write(root.join("app/style.txt"), "ok\n").unwrap();
    fs::write(root.join("app/layout.txt"), "bad\n").unwrap();
    commit(root, "a layout the check command refuses");
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "failed"]);
}

#[test]
fn an_unchanged_command_unit_answers_from_its_pass() {
    if guard_off() {
        return;
    }
    let sample = with_command_units();
    gate(&sample, &["--all"], 0);
    let doc = gate(&sample, &["--all"], 0);
    for rung in [0, 1, 3] {
        let targets = &doc["rungs"][rung]["details"]["commands"]["targets"];
        let reused = targets[0]["reused"]["origin"].as_str();
        assert!(
            reused.is_some(),
            "rung {rung} ran its command again: {doc:#}"
        );
    }
}

#[test]
fn a_changed_gate_runs_the_command_units_its_changes_reach() {
    if guard_off() {
        return;
    }
    let sample = with_command_units();
    let root = sample.dir.path();
    fs::write(root.join("app/layout.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[3], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 3), ["app-layout"], "{doc:#}");
    assert!(
        commands(&doc, 0).is_empty(),
        "the style did not change: {doc:#}"
    );
}

#[test]
fn a_lone_rung_still_refuses_a_command_unit_and_names_the_gate() {
    if guard_off() {
        return;
    }
    let sample = with_command_units();
    let root = sample.dir.path();
    for (rung, unit, file) in [
        ("lint", "app-style", "style.txt"),
        ("typecheck", "app-shapes", "shapes.txt"),
    ] {
        fs::write(root.join("app").join(file), "changed\n").unwrap();
        let out = sample.run(&[rung]);
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert_eq!(code(&out), 3, "{rung}: {said}");
        assert!(said.contains(&format!("`{unit}`")), "{rung}: {said}");
        assert!(said.contains("`fastgate gate` runs it"), "{rung}: {said}");
    }
}

#[test]
fn a_covered_command_unit_still_runs_in_the_gate() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!(
        "{CONFIG}\n[target.app-style]\nboundary = 'lane-app-tests'\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"/bin/sh\", \"-c\", \"exit 0\"]\ncache-inputs = \"declared\"\nfollows = [\"app-tests\"]\ncovered-by = [\"app-lint\"]\n"
    );
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "a lint command unit that app-lint covers");
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc)[0], "passed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-style"], "{doc:#}");
}
