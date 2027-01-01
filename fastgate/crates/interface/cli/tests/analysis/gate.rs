use crate::common::{LIGHT_JOBS, Sample, code, commit, conforms, git, guard_off};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

mod admission;
mod calls;
mod command_selection;
mod command_units;
mod coverage;
mod delta;
mod exact;
mod follow_ups;
mod git_target;
mod ground;
mod inspect;
pub(crate) mod merge;
pub(crate) mod packages;
mod review;
mod shown;
mod silent;
mod spelled_reads;
mod suite_budget;
mod test_start;
mod tmpfs_fit;
mod units;
mod unread;
mod waited;
mod waivers;
pub(crate) mod worker;

/// The boundaries of the fixture: `app` has the types and the test, and `scripts` the lint.
const APP: &str = ".fastgate/boundaries/app.yaml";
const SCRIPTS: &str = ".fastgate/boundaries/scripts.yaml";

/// tsc has a name here, so a Bun on the machine never checks in its place.
const TYPESCRIPT: &str = "tools: { typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] } }\n";
const PYTHON: &str = "tools: { lint: { name: ruff, version: 0.17.6, run: [sh, ./ruff] } }\n";
const LINTED: &str = "language: python\npaths: [app/lint.py]\nroot: app\ntypecheck: false\n";

/// What `app.tests` runs.
const PASSES: &str = r#"test "$(cat verdict.txt)" = pass"#;

/// The boundary `app`, whose test runs `command`. The test stands last, so more text can go on with
/// its options, with other commands or with options of the boundary.
fn app_with(command: &str) -> String {
    let command = word(command);
    format!(
        "language: typescript\npaths: [verdict.txt, app/**]\nroot: app\nlint: false\nformat: false\n\
         custom:\n  tests:\n    type: test\n    run: [/bin/sh, -c, {command}]\n    reads: []\n"
    )
}

/// A shell command as one word of `run`, where braces hold a name unless there are two.
fn word(command: &str) -> String {
    let command = command.replace('\'', "''");
    let command = command.replace('{', "{{").replace('}', "}}");
    format!("'{command}'")
}

pub(crate) fn fixture() -> Sample {
    let app = app_with(PASSES);
    let sample = Sample::with_config(&[
        ("languages/typescript.yaml", TYPESCRIPT),
        ("languages/python.yaml", PYTHON),
        ("boundaries/app.yaml", &app),
        ("boundaries/scripts.yaml", LINTED),
    ]);
    sample.machine("cpu=2 memory=1GiB");
    with_tools(&sample);
    commit(sample.dir.path(), "configure gate ladder");
    sample
}

/// The fake tools can run in a linked worktree, where `.git` is a file.
pub(crate) fn fixture_for_linked_worktree() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    for (file, from, to) in [
        ("app/ruff", "../.git/ruff.calls", "/dev/null"),
        ("app/tsc", "\"$top/.git/tsc.versions\"", "/dev/null"),
        ("app/tsc", "\"$top/.git/tsc.checks\"", "/dev/null"),
    ] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains(from), "{file} logs to {from}");
        fs::write(root.join(file), text.replace(from, to)).unwrap();
    }
    sample
}

/// The code of the fixture, and the tools that look at it.
fn with_tools(sample: &Sample) {
    let root = sample.dir.path();
    fs::create_dir(root.join("app")).unwrap();
    let ruff = include_str!("../../../../checks/lint/tests/fakes/ruff.sh")
        .replace(">> calls.log", ">> ../.git/ruff.calls");
    for (path, value) in [
        ("app/ruff", ruff.as_str()),
        ("app/tsc", super::native_inputs::TSC),
        ("app/lint.py", "value = 1\n"),
        ("app/a.ts", "export const value = 1;\n"),
        ("app/tsconfig.json", "{}\n"),
        ("verdict.txt", "pass\n"),
    ] {
        crate::common::write(root, path, value);
    }
}

fn gate(sample: &Sample, args: &[&str], expected: i32) -> Value {
    gate_with_env(sample, args, expected, &[])
}

fn gate_with_env(sample: &Sample, args: &[&str], expected: i32, env: &[(&str, &str)]) -> Value {
    let mut words = vec!["gate"];
    words.extend_from_slice(args);
    let defaults = [LIGHT_JOBS];
    let (doc, out) = sample.json_env(&words, &[&defaults, env].concat());
    assert_eq!(code(&out), expected, "{doc}");
    assert_eq!(doc["ok"], expected == 0, "{doc}");
    assert_eq!(doc["exit_code"], expected, "{doc}");
    doc
}

fn statuses(doc: &Value) -> Vec<&str> {
    doc["rungs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rung| rung["status"].as_str().unwrap())
        .collect()
}

fn fifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

#[test]
fn lint_failure_stops_before_typecheck() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    fs::write(sample.dir.path().join("app/lint.py"), "value = 'bad'\n").unwrap();
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["failed", "not-run", "not-run", "not-run"]);
    assert!(!sample.dir.path().join(".git/tsc.checks").exists());
}

/// Lint, the types and both tests are red. One thread runs one test after the other, so the second
/// starts only when the first one's failure stops nothing.
#[test]
fn no_fail_fast_runs_every_check_of_every_step_after_a_failure() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    for (path, text) in [
        ("app/lint.py", "value = 'bad'\n"),
        ("app/a.ts", "// broken\n"),
        ("verdict.txt", "fail\n"),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
    sample.write(
        ".fastgate/boundaries/later.yaml",
        "paths: [verdict.txt]\ncustom:\n  also: { type: test, run: ['false'], reads: [] }\n",
    );
    let doc = gate(
        &sample,
        &["--all", "--no-fail-fast", "--max-threads", "1"],
        1,
    );
    assert_eq!(statuses(&doc), ["failed", "failed", "failed", "passed"]);
    let tests = doc["rungs"][2]["details"]["targets"].as_array().unwrap();
    let states: Vec<_> = tests.iter().map(|test| &test["status"]).collect();
    assert_eq!(states, ["failed", "failed"], "{doc:#}");
}

#[test]
fn a_missing_tool_allows_later_rungs_and_never_certifies_green() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::remove_file(root.join("app/ruff")).unwrap();
    let doc = gate(&sample, &["--all"], 3);
    assert_eq!(
        statuses(&doc),
        ["could-not-run", "passed", "passed", "passed"]
    );
    fs::write(root.join("app/a.ts"), "// broken\n").unwrap();
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(
        statuses(&doc),
        ["could-not-run", "failed", "not-run", "not-run"]
    );
}

#[test]
fn a_test_failure_blocks_check_but_overlapping_boundaries_pass() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("verdict.txt"), "fail\n").unwrap();
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "failed", "not-run"]);
    fs::write(root.join("verdict.txt"), "pass\n").unwrap();
    let overlap = "paths: [app/a.ts]\ncustom:\n  ok: { type: test, run: ['true'] }\n";
    sample.write(".fastgate/boundaries/overlap.yaml", overlap);
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc), ["passed"; 4]);
}

#[test]
fn delta_reaches_a_committed_failure_outside_the_working_diff() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("verdict.txt"), "fail\n").unwrap();
    git(root, &["commit", "-qam", "break the test in a commit"]);
    let changed = gate(&sample, &["--changed"], 0);
    assert_eq!(
        statuses(&changed),
        ["no-work", "no-work", "no-work", "passed"]
    );
    let delta = gate(&sample, &["--delta", "HEAD~1"], 1);
    assert_eq!(delta["command"], "gate");
    assert_eq!(delta["mode"], "delta");
    assert!(delta["base"].is_string(), "{delta}");
    assert_ne!(delta["base"], changed["base"]);
    assert_eq!(delta["base_ref"], "HEAD~1");
    assert_eq!(delta["rungs"][2]["status"], "failed");
    conforms(&sample, &["gate"], &delta);
}

/// Agents gate a tree, commit exactly that tree and gate again. The commit changes no counted
/// file, so nothing runs a second time, also when it holds a changed boundary.
#[test]
fn a_gate_reuses_the_passes_of_the_gate_before_the_commit_of_the_same_tree() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let states = |doc: &Value| -> Vec<String> {
        let targets = doc["rungs"][2]["details"]["targets"].as_array().unwrap();
        let state = |target: &Value| target["cache"]["state"].as_str().unwrap().to_owned();
        targets.iter().map(state).collect()
    };
    gate(&sample, &["--all"], 0);
    let edited = app_with(PASSES).replace("app/**]", "app/**, manuals/**]");
    sample.write(APP, &edited);
    let draft = gate(&sample, &["--all"], 0);
    assert_eq!(states(&draft), ["fresh"], "{draft}");
    commit(sample.dir.path(), "exactly the gated tree");
    let committed = gate(&sample, &["--all"], 0);
    assert_eq!(states(&committed), ["reused"], "{committed}");
}
