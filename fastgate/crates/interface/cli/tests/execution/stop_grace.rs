//! Stopped sibling suites get SIGTERM and a bounded grace before SIGKILL: a suite that cleans up
//! exits promptly on the event, while suites that ignore SIGTERM are killed after one grace in
//! parallel rather than once per sibling.

use crate::common::{LIGHT_JOBS, Sample, alive, code};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn read_pid(path: &Path) -> i32 {
    std::fs::read_to_string(path)
        .expect("pid file")
        .trim()
        .parse()
        .expect("pid")
}

fn elapsed_since_marker(path: &Path) -> Duration {
    let written = std::fs::metadata(path)
        .expect("fail marker metadata")
        .modified()
        .expect("fail marker mtime");
    SystemTime::now()
        .duration_since(written)
        .unwrap_or_else(|_| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let at = written.duration_since(UNIX_EPOCH).unwrap_or_default();
            now.saturating_sub(at)
        })
}

fn target_field<'a>(doc: &'a Value, name: &str, field: &str) -> Option<&'a str> {
    doc["targets"]
        .as_array()?
        .iter()
        .find(|target| target["name"] == name)?[field]
        .as_str()
}

#[test]
fn a_stopped_sibling_runs_its_sigterm_cleanup_and_exits_early() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "2"

[target.sibling]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'cleanup() { kill "$child" 2>/dev/null; printf cleaned > cleaned.marker.tmp && mv cleaned.marker.tmp cleaned.marker; exit 0; }; trap cleanup TERM; sleep 60 & child=$!; printf "%s\n" "$$" > sibling.pid; touch sibling.ready; wait "$child"',
]

[target.breaker]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'i=0; while [ ! -f sibling.ready ] && [ "$i" -lt 400 ]; do sleep 0.05; i=$((i+1)); done; [ -f sibling.ready ] || exit 2; touch fail.at; exit 1',
]
"#,
    )
    .unwrap();

    let (doc, out) = sample.json_env(&["run", "sibling", "breaker"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "sibling", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("cleaned.marker"))
            .ok()
            .as_deref(),
        Some("cleaned"),
        "stopped sibling must run its SIGTERM cleanup handler before exit: {doc:#}"
    );
    assert!(
        !alive(read_pid(&root.join("sibling.pid"))),
        "sibling process must be dead"
    );
    let after_fail = elapsed_since_marker(&root.join("fail.at"));
    assert!(
        after_fail < Duration::from_secs(6),
        "sibling exited on SIGTERM, so wait should end on the event rather than the 10s grace: {after_fail:?}"
    );
}

#[test]
fn siblings_ignoring_sigterm_are_killed_after_one_grace_in_parallel() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "3"

[target.ignorer-a]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'trap "" TERM; printf "%s\n" "$$" > a.pid; touch a.ready; exec sleep 60',
]

[target.ignorer-b]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'trap "" TERM; printf "%s\n" "$$" > b.pid; touch b.ready; exec sleep 60',
]

[target.breaker]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'i=0; while { [ ! -f a.ready ] || [ ! -f b.ready ]; } && [ "$i" -lt 400 ]; do sleep 0.05; i=$((i+1)); done; [ -f a.ready ] && [ -f b.ready ] || exit 2; touch fail.at; exit 1',
]
"#,
    )
    .unwrap();

    let (doc, out) = sample.json_env(&["run", "ignorer-a", "ignorer-b", "breaker"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "ignorer-a", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "ignorer-b", "state"),
        Some("fail_fast_after_exec"),
        "{doc:#}"
    );
    assert!(
        !alive(read_pid(&root.join("a.pid"))),
        "ignorer-a must be killed at the grace"
    );
    assert!(
        !alive(read_pid(&root.join("b.pid"))),
        "ignorer-b must be killed at the grace"
    );
    let after_fail = elapsed_since_marker(&root.join("fail.at"));
    assert!(
        after_fail >= Duration::from_secs(9),
        "SIGTERM-ignoring siblings should receive the full 10s grace before SIGKILL: {after_fail:?}"
    );
    assert!(
        after_fail < Duration::from_secs(17),
        "two SIGTERM-ignoring siblings must pay the 10s grace once in parallel, not twice: {after_fail:?}"
    );
}
