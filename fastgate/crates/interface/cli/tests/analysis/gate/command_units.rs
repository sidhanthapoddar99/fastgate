//! Command units on the lint, typecheck and check rungs run in the gate, inside its lease, and
//! answer from their stored pass when nothing they read changed.

use super::{code, fixture, gate, guard_off, statuses, word};
use crate::common::{Sample, commit, stderr, stdout};
use serde_json::Value;
use std::fs;

/// Adds the command `<name>.ok` on `rung`, in a boundary of its own that holds `app/<file>`. It
/// passes while that file says `ok`.
pub(super) fn unit(sample: &Sample, name: &str, rung: &str, file: &str) {
    unit_at(sample, name, rung, &format!("app/{file}"));
}

/// The same for the file `path`.
pub(super) fn unit_at(sample: &Sample, name: &str, rung: &str, path: &str) {
    command_at(
        sample,
        (name, rung, path),
        &format!(r#"test "$(cat {path})" = ok"#),
    );
}

/// The same with a shell command that says itself when it passes. It stands last in its file, so
/// more text can go on with its options.
pub(super) fn command_at(sample: &Sample, (name, rung, path): (&str, &str, &str), command: &str) {
    let text = format!(
        "paths: [{path}]\ncustom:\n  ok:\n    type: {rung}\n    \
         run: [/bin/sh, -c, {}]\n    reads: []\n",
        word(command)
    );
    sample.write(&boundary(name), &text);
}

/// The file of the boundary `name`.
pub(super) fn boundary(name: &str) -> String {
    format!(".fastgate/boundaries/{name}.yaml")
}

/// The gate fixture with a command unit on each of the lint, typecheck and check rungs.
pub(super) fn with_command_units() -> Sample {
    let sample = fixture();
    for (name, rung) in [
        ("style", "lint"),
        ("shapes", "typecheck"),
        ("layout", "check"),
    ] {
        let file = format!("{name}.txt");
        unit(&sample, name, rung, &file);
        sample.write(&format!("app/{file}"), "ok\n");
    }
    commit(sample.dir.path(), "command units on three rungs");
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

/// Each unit runs on its own rung and fails it, a gate of changes runs only the units that they
/// reach, and an unchanged unit answers from its pass.
#[test]
fn command_units_run_on_their_rungs_and_fail_them() {
    if guard_off() {
        return;
    }
    let sample = with_command_units();
    let root = sample.dir.path();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "passed"]);
    assert_eq!(commands(&doc, 0), ["style.ok"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["shapes.ok"], "{doc:#}");
    assert_eq!(commands(&doc, 3), ["layout.ok"], "{doc:#}");

    let doc = gate(&sample, &["--all"], 0);
    for rung in [0, 1, 3] {
        let targets = &doc["rungs"][rung]["details"]["commands"]["targets"];
        let reused = targets[0]["reused"]["origin"].as_str();
        assert!(reused.is_some(), "rung {rung} ran again: {doc:#}");
    }

    fs::write(root.join("app/layout.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[3], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 3), ["layout.ok"], "{doc:#}");
    let style = commands(&doc, 0);
    assert!(style.is_empty(), "the style did not change: {doc:#}");
    commit(root, "a layout the check command refuses");
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "failed"]);

    fs::write(root.join("app/layout.txt"), "ok\n").unwrap();
    fs::write(root.join("app/style.txt"), "bad\n").unwrap();
    commit(root, "a style the lint command refuses");
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["failed", "not-run", "not-run", "not-run"]);
}

#[test]
fn a_lone_rung_still_refuses_a_command_unit_and_names_the_gate() {
    if guard_off() {
        return;
    }
    let sample = with_command_units();
    let root = sample.dir.path();
    for (rung, unit, file) in [
        ("lint", "style.ok", "style.txt"),
        ("typecheck", "shapes.ok", "shapes.txt"),
    ] {
        fs::write(root.join("app").join(file), "changed\n").unwrap();
        let out = sample.run(&[rung]);
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert_eq!(code(&out), 3, "{rung}: {said}");
        assert!(said.contains(&format!("`{unit}`")), "{rung}: {said}");
        assert!(said.contains("`fastgate gate` runs it"), "{rung}: {said}");
    }
}
