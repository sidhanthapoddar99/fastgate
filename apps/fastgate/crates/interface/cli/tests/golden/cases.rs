//! The corpus cases: one test per command family, each over a fixture project.

use super::{Recorder, check};
use crate::common::{LIGHT_JOBS, Sample, git};
use std::fs;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// A passing and a failing command target, so `run` shows both verdicts.
const TARGETS: &str = r#"[target.pass]
runner = "command"
command = ["true"]

[target.fail]
runner = "command"
command = ["/bin/sh", "-c", "echo out; echo err >&2; exit 1"]
"#;

fn targets() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), TARGETS).expect("fixture config");
    git(root, &["commit", "-qam", "two targets"]);
    sample
}

#[test]
fn run() {
    let sample = targets();
    let mut r = Recorder::new(&sample);
    r.both(&["run", "pass"], &[LIGHT_JOBS]);
    r.both(&["run", "fail"], &[LIGHT_JOBS]);
    r.both(&["run", "--no-fail-fast"], &[LIGHT_JOBS]);
    r.both(&["run", "missing"], &[]);
    r.both(&["run", "pass"], &[("FASTGATE_GUARD", "bogus")]);
    check("run", &r);
}

#[test]
fn status() {
    let sample = targets();
    let mut r = Recorder::new(&sample);
    r.both(&["status"], &[]);
    sample.run_env(&["run", "--no-fail-fast"], &[LIGHT_JOBS, super::FIXED]);
    r.both(&["status"], &[]);
    check("status", &r);
}

#[test]
fn gate() {
    let sample = crate::analysis::gate::fixture();
    let mut r = Recorder::new(&sample);
    r.both(&["gate", "--all"], &[LIGHT_JOBS]);
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").expect("break the test");
    r.both(&["gate", "--all"], &[LIGHT_JOBS]);
    // A PATH without `systemd-run` is a host with no user systemd: the gate refuses.
    let tools = sample.home.path().join("plain-tools");
    fs::create_dir(&tools).expect("a folder of plain tools");
    for tool in ["git", "sh"] {
        std::os::unix::fs::symlink(format!("/usr/bin/{tool}"), tools.join(tool))
            .expect("a plain tool");
    }
    let path = tools.to_str().expect("a UTF-8 fixture path");
    r.both(&["gate", "--all"], &[LIGHT_JOBS, ("PATH", path)]);
    check("gate", &r);
}

#[test]
fn lint_and_typecheck() {
    let sample = crate::analysis::gate::fixture();
    let mut r = Recorder::new(&sample);
    r.both(&["lint"], &[LIGHT_JOBS]);
    r.both(&["typecheck"], &[LIGHT_JOBS]);
    fs::write(sample.dir.path().join("app/lint.py"), "value = 'bad'\n").expect("a finding");
    r.both(&["lint"], &[LIGHT_JOBS]);
    r.both(&["typecheck", "--changed", "HEAD~1"], &[LIGHT_JOBS]);
    check("lint_and_typecheck", &r);
}

/// Starts `queue exec` for `run` with `threads` in the background on the fixed machine.
fn exec(sample: &Sample, run: &str, threads: &str, command: &[&str]) -> std::process::Child {
    let mut args = vec![
        "queue",
        "exec",
        "--edit",
        "--run",
        run,
        "--threads",
        threads,
        "--memory",
        "32MiB",
        "--",
    ];
    args.extend_from_slice(command);
    sample
        .command()
        .args(&args)
        .env(super::FIXED.0, super::FIXED.1)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("fastgate starts")
}

/// Waits until the fixed queue shows `running` runs and `waiting` waiters, and the holder's
/// command runs.
fn settled(sample: &Sample, running: usize, waiting: usize) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let out = sample.run_env(&["queue", "--json"], &[super::FIXED]);
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        let n = |k: &str| doc["queue"][k].as_array().map_or(0, Vec::len);
        let record = sample.runtime().join("fastgate/queue/v5/leases/full.run");
        let started = std::fs::read(record)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|r| r["stage"] == "running");
        if n("running") == running && n("waiting") == waiting && started {
            return;
        }
        assert!(Instant::now() < end, "the queue never settled: {doc:#}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn queue() {
    let sample = crate::queue::sample();
    let mut r = Recorder::new(&sample);
    r.both(&["queue"], &[]);
    r.both(&["queue", "why", "absent"], &[]);
    r.both(&["queue", "cancel", "absent"], &[]);
    let full = exec(&sample, "full", "16", &["sleep", "60"]);
    settled(&sample, 1, 0);
    let next = exec(&sample, "next", "2", &["true"]);
    settled(&sample, 1, 1);
    r.both(&["queue"], &[]);
    r.both(&["queue", "why", "next"], &[]);
    r.both(&["queue", "why", "full"], &[]);
    r.text(&["queue", "cancel", "full", "--json"], &[]);
    r.record("queue exec --run full (cancelled)", full.wait_with_output());
    r.record(
        "queue exec --run next (after the cancel)",
        next.wait_with_output(),
    );
    r.both(&["queue", "cancel", "--project", "fixture"], &[]);
    r.both(&["queue"], &[]);
    check("queue", &r);
}

#[test]
fn machine_status() {
    let sample = targets();
    let mut r = Recorder::new(&sample);
    sample.run_env(&["run", "pass"], &[LIGHT_JOBS, super::FIXED]);
    r.host();
    r.text(&["status", "--machine", "--json"], &[]);
    check("machine_status", &r);
}

#[test]
fn doctor() {
    let sample = targets();
    let mut r = Recorder::new(&sample);
    r.host();
    r.both(&["doctor"], &[]);
    check("doctor", &r);
}

#[test]
fn explain() {
    let sample = targets();
    let mut r = Recorder::new(&sample);
    r.both(&["explain", "FG1002"], &[]);
    r.both(&["explain", "FG8003"], &[]);
    r.both(&["explain"], &[]);
    r.both(&["explain", "FG0000"], &[]);
    check("explain", &r);
}
