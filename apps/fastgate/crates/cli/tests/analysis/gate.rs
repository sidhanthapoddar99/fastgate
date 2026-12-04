use crate::common::{LIGHT_JOBS, Sample, code, git, guard_off};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

mod admission;
mod all_hit;
mod coverage;
mod delta_git;
mod follow_ups;
mod git_target;
mod hook_payload;
mod landing;
mod landing_child_fit;
mod lanes;
mod prepared;
mod rebuild;
mod reuse;
mod review;
mod shared_store;
mod suite_budget;
mod tmpfs_fit;

const CONFIG: &str = r#"
[[gate-coverage-exempt]]
paths = ["app/*.ts"]
rungs = ["lint"]
reason = "This fixture exercises lint with Ruff."

[[gate-coverage-exempt]]
paths = ["app/*.py"]
rungs = ["typecheck"]
reason = "This fixture exercises typechecking with TypeScript."

[share]
memory = "1GiB"
cpu = "2"

[target.app-tests]
runner = "command"
command = ["/bin/sh", "-c", "test \"$(cat verdict.txt)\" = pass"]
cache-inputs = "declared"
owns = ["verdict.txt", "app/**"]

[target.app-lint]
runner = "ruff"
rung = "lint"
root = "app"
paths = ["lint.py"]
launcher = ["sh"]
executable = "./ruff"
version = "0.17.6"
follows = ["app-tests"]

[target.app-types]
runner = "tsc"
rung = "typecheck"
root = "app"
version = "7.0.2"
executable = "./tsc"
launcher = ["sh"]
follows = ["app-tests"]
cache-inputs = "declared"
project-file = "tsconfig.json"
"#;

pub(crate) fn fixture() -> Sample {
    configure(Sample::new())
}

/// The fake tools can run in a linked worktree, where `.git` is a file.
pub(crate) fn fixture_for_linked_worktree() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    for (file, from, to) in [
        ("app/ruff", "../.git/ruff.calls", "/dev/null"),
        ("app/tsc", "\"$controls/tsc.$2\"", "/dev/null"),
        ("app/tsc", "\"$top/.git/tsc.checks\"", "/dev/null"),
    ] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        assert!(text.contains(from), "{file} logs to {from}");
        fs::write(root.join(file), text.replace(from, to)).unwrap();
    }
    sample
}

fn configure(sample: Sample) -> Sample {
    let root = sample.dir.path();
    fs::create_dir(root.join("app")).unwrap();
    let ruff = include_str!("../../../lint/tests/fakes/ruff.sh")
        .replace(">> calls.log", ">> ../.git/ruff.calls");
    for (path, value) in [
        ("fastgate.toml", CONFIG),
        ("app/ruff", &ruff),
        ("app/tsc", super::native_cache::TSC),
        ("app/lint.py", "value = 1\n"),
        ("app/a.ts", "export const value = 1;\n"),
        ("app/tsconfig.json", "{}\n"),
        ("verdict.txt", "pass\n"),
    ] {
        fs::write(root.join(path), value).unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "configure gate ladder"]);
    sample
}

fn gate(sample: &Sample, args: &[&str], expected: i32) -> Value {
    gate_with_env(sample, args, expected, &[])
}

fn gate_with_env(sample: &Sample, args: &[&str], expected: i32, env: &[(&str, &str)]) -> Value {
    let mut words = vec!["gate"];
    words.extend_from_slice(args);
    let defaults = [LIGHT_JOBS, ("FASTGATE_CACHE_SAMPLE_BPS", "0")];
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

fn with_test_command(command: &str) -> String {
    CONFIG.replace("test \\\"$(cat verdict.txt)\\\" = pass", command)
}

#[test]
fn the_full_ladder_reuses_both_caches_across_two_machine_grants() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let first = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&first), ["passed"; 4]);
    let edit = &first["rungs"][0]["details"]["lease"];
    assert_ne!(edit, &first["lease"]);
    assert_eq!(edit, &first["rungs"][1]["details"]["lease"]);
    let next = gate(&sample, &["--all"], 0);
    for index in [1, 2] {
        assert_eq!(
            next["rungs"][index]["details"]["cache"][0]["decision"], "hit",
            "{next}"
        );
    }
    assert_eq!(
        fs::read_to_string(root.join(".git/tsc.checks"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let ruff = fs::read_to_string(root.join(".git/ruff.calls")).unwrap();
    assert_eq!(
        ruff.lines()
            .filter(|line| line.starts_with("argv: --version"))
            .count(),
        2
    );
    let rerun = gate(&sample, &["--all", "--rerun"], 0);
    for index in [1, 2] {
        assert_eq!(
            rerun["rungs"][index]["details"]["cache"][0]["decision"], "bypassed",
            "{rerun}"
        );
    }
    assert_eq!(
        fs::read_to_string(root.join(".git/tsc.checks"))
            .unwrap()
            .lines()
            .count(),
        2
    );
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
fn the_test_and_check_rungs_each_report_an_observed_failure() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("verdict.txt"), "fail\n").unwrap();
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "failed", "not-run"]);
    fs::write(root.join("verdict.txt"), "pass\n").unwrap();
    let path = root.join("fastgate.toml");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(path, format!("{config}\n[target.overlap]\nrunner = 'command'\ncommand = ['true']\nowns = ['app/a.ts']\n")).unwrap();
    let doc = gate(&sample, &["--all"], 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "failed"]);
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
    assert_ne!(delta["base"], changed["base"]);
    assert_eq!(delta["base_ref"], "HEAD~1");
    assert_eq!(delta["rungs"][2]["status"], "failed");
}
