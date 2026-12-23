//! The corpus cases: one test per command family, each over a fixture project.

use super::{Recorder, check, compare};
use crate::common::io_host::{IoHost, State};
use crate::common::{LIGHT_JOBS, Sample, git};
use std::fs;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// A passing and a failing command target, so `run` shows both verdicts.
const TARGETS: &str = r#"
[boundary.fixture]
paths = ['**']
[target.pass]
boundary = 'fixture'
runner = "command"
command = ["true"]

[target.fail]
boundary = 'fixture'
runner = "command"
command = ["/bin/sh", "-c", "echo out; echo err >&2; exit 1"]
"#;

fn targets() -> Sample {
    with_targets(Sample::new())
}

/// [`targets`] without insights. They judge how long the last runs took, so on a busy machine a
/// case that runs one target several times would say what the machine did.
fn targets_without_insights() -> Sample {
    let config = format!("{TARGETS}\n[general]\nshow-insights = false\n");
    with_config(Sample::new(), &config)
}

fn with_targets(sample: Sample) -> Sample {
    with_config(sample, TARGETS)
}

fn with_config(sample: Sample, config: &str) -> Sample {
    let root = sample.dir.path();
    crate::common::write_test_project(root.join("fastgate.toml"), config).expect("fixture config");
    git(root, &["commit", "-qam", "two targets"]);
    sample
}

/// A fixture whose checkout sits on the slot's own build disk, whatever filesystem `TMPDIR` is.
/// `doctor` lists the free space of the checkout's filesystem and skips a RAM-backed one, so a
/// checkout in a tmpfs `TMPDIR` would drop that line and the case would test the host instead of
/// the code.
fn targets_on_disk() -> Sample {
    let sample = with_targets(Sample::in_target_dir());
    let kind = rustix::fs::statfs(sample.dir.path())
        .expect("the fixture checkout's filesystem")
        .f_type;
    // The type tmpfs reports through `statfs`, typed as this target's `f_type`.
    let tmpfs = 0x0102_1994;
    assert_ne!(
        kind,
        tmpfs,
        "the build folder {} is on tmpfs, so doctor would list no disk for the checkout; put the \
         target folder on a disk",
        env!("CARGO_TARGET_TMPDIR")
    );
    sample
}

#[test]
fn run() {
    let sample = targets_without_insights();
    let mut r = Recorder::new(&sample);
    r.both(&["run", "pass", "--no-cache"], &[LIGHT_JOBS]);
    r.both(&["run", "fail", "--no-cache"], &[LIGHT_JOBS]);
    r.both(&["run", "--no-fail-fast", "--no-cache"], &[LIGHT_JOBS]);
    // The first run stores the pass that answers the two of the case.
    sample.run_env(&["run", "pass"], &[LIGHT_JOBS, super::FIXED]);
    r.both(&["run", "pass"], &[LIGHT_JOBS]);
    r.both(&["run", "missing"], &[]);
    r.both(&["run", "pass"], &[("FASTGATE_GUARD", "bogus")]);
    r.both(
        &["run", "pass", "--no-cache"],
        &[LIGHT_JOBS, ("FASTGATE_GUARD", "off")],
    );
    check("run", &r);
}

#[test]
fn run_write_cap() {
    if !crate::common::fixture::readable_write_counter("golden::cases::run_write_cap") {
        return;
    }
    let sample = targets_without_insights();
    // The recorded command already has a case count and a duration estimate.
    let warm = sample.run_env(&["run", "pass", "--no-cache"], &[LIGHT_JOBS, super::FIXED]);
    assert!(warm.status.success(), "{warm:?}");
    let mut r = Recorder::new(&sample);
    r.both(
        &["run", "pass", "--no-cache", "--write-cap", "1073741824"],
        &[LIGHT_JOBS],
    );
    check("run_write_cap", &r);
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
    r.both(&["gate", "--all", "--no-cache"], &[LIGHT_JOBS]);
    // The first gate stores the pass that answers the two of the case.
    sample.run_env(&["gate", "--all"], &[LIGHT_JOBS, super::FIXED]);
    r.both(&["gate", "--all"], &[LIGHT_JOBS]);
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").expect("break the test");
    r.both(&["gate", "--all", "--no-cache"], &[LIGHT_JOBS]);
    // A PATH without `busctl` is a host with no user systemd: the gate refuses.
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
    // The recorded status describes a checkout on tmpfs, with no disk to list.
    let sample = with_targets(Sample::in_target_folder(std::path::Path::new("/dev/shm")));
    let mut r = Recorder::new(&sample);
    sample.run_env(&["run", "pass"], &[LIGHT_JOBS, super::FIXED]);
    r.host();
    r.on(IoHost::new(State::Off));
    r.text(&["status", "--machine", "--json"], &[]);
    check("machine_status", &r);
}

/// What the live view offers for the write counter: to turn it on, to wait, or nothing.
#[test]
fn the_write_counters_row_in_each_state() {
    let sample = Sample::new();
    let rows = State::ALL.map(|state| {
        let io = IoHost::new(state);
        let (doc, out) = sample.json_env(&["status", "--machine"], &[io.env()]);
        assert_eq!(out.status.code(), Some(0), "{doc}");
        let rows = doc["status"]["capabilities"].as_array().expect("rows");
        let row = rows.iter().find(|row| row["name"] == "io-accounting");
        let row = serde_json::to_string_pretty(row.expect("the counter's row")).expect("JSON");
        format!("== {}\n{row}\n", state.name())
    });
    compare("write_counter_row", &rows.join("\n"));
}

#[test]
fn doctor() {
    let sample = targets_on_disk();
    for state in State::ALL {
        let mut r = Recorder::new(&sample);
        r.host();
        r.on(IoHost::new(state));
        r.both(&["doctor"], &[]);
        check(&format!("doctor_write_counter_{}", state.name()), &r);
    }
}

#[test]
fn explain() {
    let sample = targets();
    let mut r = Recorder::new(&sample);
    r.both(&["explain", "FG1002"], &[]);
    r.both(&["explain", "FG8003"], &[]);
    r.text(&["explain"], &[]);
    r.both(&["explain", "FG0000"], &[]);
    check("explain", &r);
}

/// The sums behind the view's Activity page come only with `--activity`, and hold the days asked
/// and as many before them.
#[test]
fn machine_activity() {
    let sample = targets();
    sample.run_env(&["run", "pass"], &[LIGHT_JOBS, super::FIXED]);
    let (plain, _) = sample.json(&["status", "--machine"]);
    assert!(
        plain["status"].get("activity").is_none(),
        "not read unless asked"
    );
    let (doc, out) = sample.json(&["status", "--machine", "--activity", "7"]);
    assert_eq!(out.status.code(), Some(0));
    let activity = &doc["status"]["activity"];
    assert_eq!(activity["state"], "read");
    let days = activity["days"].as_array().expect("days");
    assert_eq!(days.len(), 1, "one starter and one project ran today");
    assert_eq!(
        (days[0]["age"].as_u64(), days[0]["runs"].as_u64()),
        (Some(0), Some(1))
    );
    let ages = activity["hours"]
        .as_array()
        .expect("hours")
        .iter()
        .chain(days);
    assert!(ages.into_iter().all(|b| b["age"].as_u64() < Some(14)));
    let starters = activity["starters"].as_array().expect("starters");
    assert!(!starters.is_empty() && starters.iter().all(|s| s["days"] == 7));
}
