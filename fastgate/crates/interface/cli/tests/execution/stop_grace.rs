//! Stopped sibling suites get SIGTERM and a bounded grace before SIGKILL: a suite that cleans up
//! exits promptly on the event, while suites that ignore SIGTERM are killed after one grace in
//! parallel rather than once per sibling.

use crate::common::{LIGHT_JOBS, SHORT_RETIREMENT, Sample, alive, code, commit};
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

fn target_row<'a>(doc: &'a Value, name: &str) -> Option<&'a Value> {
    doc["targets"]
        .as_array()?
        .iter()
        .find(|target| target["name"] == name)
}

fn target_field<'a>(doc: &'a Value, name: &str, field: &str) -> Option<&'a str> {
    target_row(doc, name)?[field].as_str()
}

fn cache_state<'a>(doc: &'a Value, name: &str) -> Option<&'a str> {
    target_row(doc, name)?["cache"]["state"].as_str()
}

#[test]
fn a_stopped_sibling_runs_its_sigterm_cleanup_and_exits_early() {
    let state = tempfile::tempdir().expect("state dir");
    let state_dir = state.path().display();
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            r#"
[share]
cpu = "2"
memory = "384MiB"

[target.sibling]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'STATE="{state_dir}"; if [ -f "$STATE/allow-pass" ]; then printf fresh > "$STATE/ran-fresh.marker"; exit 0; fi; cleanup() {{ kill "$child" 2>/dev/null; printf cleaned > "$STATE/cleaned.marker.tmp" && mv "$STATE/cleaned.marker.tmp" "$STATE/cleaned.marker"; exit 0; }}; trap cleanup TERM; sleep 60 & child=$!; printf "%s\n" "$$" > "$STATE/sibling.pid"; touch "$STATE/sibling.ready"; wait "$child"',
]

[target.breaker]
runner = "command"
timeout = "60s"
command = [
  "sh",
  "-c",
  'STATE="{state_dir}"; i=0; while [ ! -f "$STATE/sibling.ready" ] && [ "$i" -lt 400 ]; do sleep 0.05; i=$((i+1)); done; [ -f "$STATE/sibling.ready" ] || exit 2; touch "$STATE/fail.at"; exit 1',
]
"#
        ),
    )
    .unwrap();
    commit(root, "stop-grace fixture");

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
        std::fs::read_to_string(state.path().join("cleaned.marker"))
            .ok()
            .as_deref(),
        Some("cleaned"),
        "stopped sibling must run its SIGTERM cleanup handler before exit: {doc:#}"
    );
    assert!(
        !alive(read_pid(&state.path().join("sibling.pid"))),
        "sibling process must be dead"
    );
    let after_fail = elapsed_since_marker(&state.path().join("fail.at"));
    assert!(
        after_fail < Duration::from_secs(10),
        "sibling exited on SIGTERM, so wait should end on the event rather than the 10s grace: {after_fail:?}"
    );

    // Repo inputs did not change: a stopped sibling that exited 0 during cleanup must leave no
    // cached pass behind, while a third unchanged run must reuse the stored pass.
    assert_fresh_then_reused(&sample, state.path());
}

fn assert_fresh_then_reused(sample: &Sample, state: &Path) {
    std::fs::write(state.join("allow-pass"), b"ok").expect("allow pass");
    let (fresh, fresh_out) = sample.json_env(&["run", "sibling"], &[LIGHT_JOBS]);
    assert_eq!(code(&fresh_out), 0, "{fresh:#}");
    assert_eq!(target_field(&fresh, "sibling", "status"), Some("passed"));
    assert_ne!(cache_state(&fresh, "sibling"), Some("reused"), "{fresh:#}");
    assert!(
        target_row(&fresh, "sibling").is_some_and(|row| row["reused"].is_null()),
        "stopped sibling must not reuse a pass: {fresh:#}"
    );
    assert_eq!(
        std::fs::read_to_string(state.join("ran-fresh.marker"))
            .ok()
            .as_deref(),
        Some("fresh"),
        "follow-up run must execute the stopped sibling fresh: {fresh:#}"
    );

    // Positive control: repeating the unchanged passing command reuses its stored pass.
    std::fs::remove_file(state.join("ran-fresh.marker")).expect("remove fresh marker");
    let (reused, reused_out) = sample.json_env(&["run", "sibling"], &[LIGHT_JOBS]);
    assert_eq!(code(&reused_out), 0, "{reused:#}");
    assert_eq!(target_field(&reused, "sibling", "status"), Some("passed"));
    assert_eq!(
        cache_state(&reused, "sibling"),
        Some("reused"),
        "third unchanged run must reuse the stored pass: {reused:#}"
    );
    assert!(
        target_row(&reused, "sibling").is_some_and(|row| row["reused"].is_object()),
        "third unchanged run must record a reused pass: {reused:#}"
    );
    assert!(
        !state.join("ran-fresh.marker").exists(),
        "reused third run must not re-execute the sibling command"
    );
}

/// Seven siblings that would take 3.5 s with a grace of half a second for each.
#[test]
fn siblings_ignoring_sigterm_are_killed_after_one_grace_in_parallel() {
    const SIBLINGS: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];
    let sample = Sample::new();
    let root = sample.dir.path();
    let target = |name: &str, script: &str| {
        format!(
            "[target.{name}]\nrunner = 'command'\ntimeout = '60s'\ncommand = ['sh', '-c', '''{script}''']\n"
        )
    };
    let mut config = String::from("[share]\ncpu = '8'\nmemory = '1GiB'\n");
    let mut ready = String::from("true");
    for name in SIBLINGS {
        let ignores = "trap '' TERM; echo $$ > NAME.pid; touch NAME.ready; exec sleep 60";
        config.push_str(&target(name, &ignores.replace("NAME", name)));
        ready.push_str(&format!(" && [ -f {name}.ready ]"));
    }
    let breaks = format!(
        "i=0; until {ready}; do [ $i -lt 400 ] || exit 2; sleep 0.05; i=$((i+1)); done; \
         touch fail.at; exit 1"
    );
    config.push_str(&target("breaker", &breaks));
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();

    let (doc, out) = sample.json_env(&["run"], &[LIGHT_JOBS, SHORT_RETIREMENT]);
    let after_fail = elapsed_since_marker(&root.join("fail.at"));
    assert_eq!(code(&out), 1, "{doc:#}");
    let breaker = target_field(&doc, "breaker", "status");
    assert_eq!(breaker, Some("failed"), "{doc:#}");
    for name in SIBLINGS {
        let state = target_field(&doc, name, "state");
        assert_eq!(state, Some("fail_fast_after_exec"), "{name}: {doc:#}");
        let pid = read_pid(&root.join(format!("{name}.pid")));
        assert!(!alive(pid), "{name} must be killed at the grace");
    }
    assert!(
        after_fail >= Duration::from_millis(500),
        "each sibling gets the whole grace before SIGKILL: {after_fail:?}"
    );
    assert!(
        after_fail < Duration::from_millis(500) * SIBLINGS.len() as u32,
        "the siblings share one grace: {after_fail:?}"
    );
}
