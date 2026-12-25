//! Which command units the gate selects on each rung: from the plan, with the files Git does not
//! show, from the tree as each rung finds it, and with a rung that has no native unit at all.

use super::command_units::{commands, unit, unit_at};
use super::{APP, LINTED, PASSES, SCRIPTS, app_with, fifo, fixture, gate, guard_off, statuses};
use crate::common::busy::until_beside;
use crate::common::{LIGHT_JOBS, Sample, commit};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Stdio;

mod ignored;

/// The gate fixture's test with a command unit as the only unit of the lint and the typecheck rung.
fn command_only() -> Sample {
    let sample = fixture();
    let tests = app_with(PASSES) + "typecheck: false\n";
    sample.config(&[("boundaries/app.yaml", &tests)]);
    for (name, rung) in [("style", "lint"), ("shapes", "typecheck")] {
        let file = format!("{name}.txt");
        unit(&sample, name, rung, &file);
        sample.write(&format!("app/{file}"), "ok\n");
    }
    commit(
        sample.dir.path(),
        "command units alone on lint and typecheck",
    );
    sample
}

#[test]
fn a_rung_with_only_command_units_runs_them_in_every_mode() {
    if guard_off() {
        return;
    }
    let sample = command_only();
    let root = sample.dir.path();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc)[..2], ["passed", "passed"], "{doc:#}");
    assert_eq!(commands(&doc, 0), ["style.ok"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["shapes.ok"], "{doc:#}");

    fs::write(root.join("app/style.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["style.ok"], "{doc:#}");
    fs::write(root.join("app/style.txt"), "ok\n").unwrap();
    let doc = gate(&sample, &["--changed"], 0);
    assert_eq!(
        commands(&doc, 0),
        ["style.ok"],
        "it was not green: {doc:#}"
    );

    fs::write(root.join("app/shapes.txt"), "bad\n").unwrap();
    commit(root, "a shape the typecheck command refuses");
    let doc = gate(&sample, &["--delta", "HEAD~1"], 1);
    assert_eq!(statuses(&doc)[..2], ["no-work", "failed"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["shapes.ok"], "{doc:#}");
}

/// The start of a unit's command that waits, after it writes `.git/ready`, until the gate's
/// [`paused`] releases it. It opens the pipe before it says it is ready, and the pipe is gone once
/// released, so a second run of the unit fails at once instead of waiting for a writer that never
/// comes.
pub(super) const WAITS: &str = "exec 3< .git/release; touch .git/ready; cat <&3 > /dev/null;";

/// A gate with `args` whose test rung waits until `between` has run; the check rung's command then
/// judges `layout/rules.txt`.
fn check_after_tests_pause(args: &[&str], between: impl FnOnce(&Path)) -> Value {
    let sample = fixture();
    let root = sample.dir.path();
    sample.write(APP, &app_with(&format!("{WAITS} {PASSES}")));
    unit_at(&sample, "layout", "check", "layout/rules.txt");
    sample.write("layout/rules.txt", "ok\n");
    commit(root, "a check command in a boundary of its own");
    // Only the test target's boundary changed when the gate starts.
    fs::write(root.join("app/note.txt"), "a note\n").unwrap();
    paused(&sample, args, between)
}

/// A gate of `sample` with `args`, one unit of which [`WAITS`] until `between` has run.
pub(super) fn paused(sample: &Sample, args: &[&str], between: impl FnOnce(&Path)) -> Value {
    let root = sample.dir.path();
    let release = root.join(".git/release");
    let ready = root.join(".git/ready");
    let _ = fs::remove_file(&ready);
    fifo(&release);
    // Held open for reading and writing, so neither side's open waits; the test's `cat` ends
    // when this end closes.
    let barrier = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&release)
        .unwrap();
    let mut words = vec!["gate", "--json"];
    words.extend_from_slice(args);
    let mut child = sample
        .command()
        .args(&words)
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_beside(&mut child, "the test rung started", || ready.is_file());
    between(root);
    fs::remove_file(&release).unwrap();
    drop(barrier);
    let out = child.wait_with_output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn the_check_rung_selects_from_the_tree_it_finds() {
    if guard_off() {
        return;
    }
    let doc = check_after_tests_pause(&["--changed"], |root| {
        fs::write(root.join("layout/rules.txt"), "bad\n").unwrap();
    });
    assert_eq!(doc["exit_code"], 1, "{doc:#}");
    assert_eq!(statuses(&doc)[3], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 3), ["layout.ok"], "{doc:#}");
}

#[test]
fn a_commit_during_the_tests_keeps_the_gate_base() {
    if guard_off() {
        return;
    }
    for args in [&["--changed"][..], &["--delta", "HEAD"]] {
        let doc = check_after_tests_pause(args, |root| {
            fs::write(root.join("layout/rules.txt"), "bad\n").unwrap();
            commit(root, "the bad layout, committed while the tests ran");
        });
        assert_eq!(doc["exit_code"], 1, "{args:?}: {doc:#}");
        assert_eq!(statuses(&doc)[3], "failed", "{args:?}: {doc:#}");
        assert_eq!(commands(&doc, 3), ["layout.ok"], "{args:?}: {doc:#}");
    }
}

#[test]
fn a_rung_takes_the_time_of_its_commands() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let slow = "  slow: { type: check, run: [sleep, '1'], reads: [] }\n";
    sample.write(APP, &(app_with(PASSES) + slow));
    commit(root, "a slow check command");
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(commands(&doc, 3), ["app.slow"], "{doc:#}");
    let took = doc["rungs"][3]["elapsed_ms"].as_u64().unwrap();
    assert!(took >= 1000, "the check rung took {took} ms: {doc:#}");
}

/// The lint beside the command finds the config of its tool itself. A command says that it reads it.
#[test]
fn a_command_that_reads_the_config_of_a_tool_runs_when_only_that_changed() {
    if guard_off() {
        return;
    }
    for (rung, index, mode) in [
        ("lint", 0, &["--changed"][..]),
        ("typecheck", 1, &["--delta", "HEAD~1"]),
        ("check", 3, &["--changed"]),
    ] {
        let sample = fixture();
        let root = sample.dir.path();
        let policy = format!(
            "custom:\n  policy:\n    type: {rung}\n    \
             run: [grep, -q, line-length = 100, app/ruff.toml]\n    reads: [app/ruff.toml]\n"
        );
        sample.write(SCRIPTS, &format!("{LINTED}{policy}"));
        fs::write(root.join("app/ruff.toml"), "line-length = 100\n").unwrap();
        commit(root, "a policy on Ruff's config");

        fs::write(root.join("app/ruff.toml"), "line-length = 200\n").unwrap();
        if mode[0] == "--delta" {
            commit(root, "a Ruff setting the policy forbids");
        }
        let base = mode.get(1).unwrap_or(&"HEAD");
        let (plan, _) = sample.json(&["plan", "--changed", base, "--rung", rung]);
        let named = plan["targets"].to_string();
        assert!(named.contains("\"scripts.policy\""), "{rung}: {plan:#}");
        if rung == "lint" {
            assert!(named.contains("\"app.lint\""), "{rung}: {plan:#}");
        }
        let doc = gate(&sample, mode, 1);
        assert_eq!(statuses(&doc)[index], "failed", "{rung}: {doc:#}");
        assert_eq!(commands(&doc, index), ["scripts.policy"], "{rung}: {doc:#}");
    }
}

#[test]
fn a_command_on_each_lint_rung_is_never_both_run_and_left_out() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    for (name, rung) in [("style", "lint"), ("layout", "format")] {
        let file = format!("{name}.txt");
        unit(&sample, name, rung, &file);
        sample.write(&format!("app/{file}"), "ok\n");
    }
    commit(root, "a lint and a format command");
    let doc = gate(&sample, &["--all"], 0);
    let ran = commands(&doc, 0);
    assert_eq!(ran, ["style.ok", "layout.ok"], "{doc:#}");
    let left = doc["rungs"][0]["details"]["commands"]["left_out"].to_string();
    assert!(
        left.contains("app.tests"),
        "the other targets are listed: {doc:#}"
    );
    for name in ran {
        assert!(
            !left.contains(&format!("\"{name}\"")),
            "{name} is listed as left out: {doc:#}"
        );
    }
}
