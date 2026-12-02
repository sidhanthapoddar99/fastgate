use crate::common::{LIGHT_JOBS, Sample, code, git, guard_off};
use serde_json::Value;
use std::fs;

mod prepared;
mod review;

const CONFIG: &str = r#"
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

fn configure(sample: Sample) -> Sample {
    let root = sample.dir.path();
    fs::create_dir(root.join("app")).unwrap();
    let ruff = include_str!("../../../lint/tests/fakes/ruff.sh")
        .replace(">> calls.log", ">> ../.git/ruff.calls");
    for (path, value) in [
        ("fast-gate.toml", CONFIG),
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
    let mut words = vec!["gate"];
    words.extend_from_slice(args);
    let (doc, out) = sample.json_env(&words, &[LIGHT_JOBS, ("FASTGATE_CACHE_SAMPLE_BPS", "0")]);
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

#[test]
fn the_full_ladder_reuses_both_caches_under_one_machine_grant() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let first = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&first), ["passed"; 4]);
    assert_eq!(first["rungs"][0]["details"]["lease"], first["lease"]);
    assert_eq!(first["rungs"][1]["details"]["lease"], first["lease"]);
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
    assert_eq!(
        rerun["rungs"][2]["details"]["cache"][0]["decision"],
        "bypassed"
    );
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
    let path = root.join("fast-gate.toml");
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

#[test]
fn the_test_target_borrows_the_only_machine_admission_and_interrupt_retires_it() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let path = root.join("fast-gate.toml");
    let config = fs::read_to_string(&path).unwrap().replace(
        "test \\\"$(cat verdict.txt)\\\" = pass",
        "touch .git/gate.ready; cat .git/gate.release",
    );
    fs::write(path, config).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join(".git/gate.release"))
            .status()
            .unwrap()
            .success()
    );
    let store_path = sample.runtime().join("fastgate/queue");
    let mut command = sample.command();
    command
        .args(["gate", "--all", "--rerun", "--json"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1);
    let out = crate::common::interrupt::interrupt_after_inspecting_barrier(
        &mut command,
        &root.join(".git/gate.ready"),
        || {
            let store = crate::common::interrupt::active_store(&store_path);
            let scan = store.scan().unwrap();
            let mut roots = scan
                .leases
                .iter()
                .filter(|entry| entry.lease.ticket.parent.is_none());
            let grant = &roots
                .next()
                .expect("the ladder holds a machine grant")
                .lease
                .ticket;
            assert_eq!(grant.who.target, "gate");
            assert!(
                roots.next().is_none(),
                "only one lease can charge the machine"
            );
            assert!(
                scan.leases
                    .iter()
                    .any(|entry| entry.lease.ticket.parent.as_ref() == Some(&grant.registration()))
            );
        },
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 130, "{doc}");
    assert_eq!(doc["ok"], false);
    assert_eq!(
        statuses(&doc),
        ["passed", "passed", "interrupted", "not-run"],
        "{doc}"
    );
    let store = crate::common::interrupt::active_store(&store_path);
    assert!(store.scan().unwrap().leases.is_empty());
}
