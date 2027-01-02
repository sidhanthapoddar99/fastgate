//! Stopped sibling suites get SIGTERM and a bounded grace before SIGKILL: a suite that cleans up
//! exits promptly on the event, while suites that ignore SIGTERM are killed after one grace in
//! parallel rather than once per sibling.

use crate::common::{FIXED_QUEUE, LIGHT_JOBS, SHORT_RETIREMENT, Sample, alive, code, commit};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn read_pid(path: &Path) -> i32 {
    std::fs::read_to_string(path)
        .expect("pid file")
        .trim()
        .parse()
        .expect("pid")
}

/// When the file at `path` was last written or touched.
fn written(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|found| found.modified())
        .unwrap_or_else(|why| panic!("{}: {why}", path.display()))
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

/// The clean-up starts programs of its own, as one that removes a container does. The `sleep` is one
/// that takes its time: a stop that asks these to end too leaves the clean-up half done.
#[test]
fn a_stopped_sibling_runs_its_sigterm_cleanup_and_exits_early() {
    let state = tempfile::tempdir().expect("state dir");
    let state_dir = state.path().display();
    let suites = format!(
        r#"paths: ['**']
limit: 60s
custom:
  sibling:
    type: test
    reads: []
    run:
      - sh
      - -c
      - 'STATE="{state_dir}"; if [ -f "$STATE/allow-pass" ]; then printf fresh > "$STATE/ran-fresh.marker"; exit 0; fi; cleanup() {{{{ kill "$child" 2>/dev/null; sleep 0.3 && printf cleaned > "$STATE/cleaned.marker.tmp" && mv "$STATE/cleaned.marker.tmp" "$STATE/cleaned.marker"; exit 0; }}}}; trap cleanup TERM; sleep 60 & child=$!; printf "%s\n" "$$" > "$STATE/sibling.pid"; touch "$STATE/sibling.ready"; wait "$child"'
  breaker:
    type: test
    run:
      - sh
      - -c
      - 'STATE="{state_dir}"; i=0; while [ ! -f "$STATE/sibling.ready" ] && [ "$i" -lt 400 ]; do sleep 0.05; i=$((i+1)); done; [ -f "$STATE/sibling.ready" ] || exit 2; touch "$STATE/fail.at"; exit 1'
"#
    );
    let sample = Sample::with_config(&[("boundaries/suites.yaml", &suites)]);
    sample.machine("cpu=2 memory=384MiB");
    commit(sample.dir.path(), "stop-grace fixture");

    let env = [LIGHT_JOBS, FIXED_QUEUE];
    let (doc, out) = sample.json_env(&["run", "suites.sibling", "suites.breaker"], &env);
    assert_eq!(code(&out), 1, "{doc:#}");
    assert_eq!(
        target_field(&doc, "suites.breaker", "status"),
        Some("failed"),
        "{doc:#}"
    );
    assert_eq!(
        target_field(&doc, "suites.sibling", "state"),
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
    let after_fail = written(&state.path().join("fail.at"))
        .elapsed()
        .unwrap_or_default();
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
    let (fresh, fresh_out) = sample.json_env(&["run", "suites.sibling"], &[LIGHT_JOBS]);
    assert_eq!(code(&fresh_out), 0, "{fresh:#}");
    assert_eq!(
        target_field(&fresh, "suites.sibling", "status"),
        Some("passed")
    );
    assert_ne!(
        cache_state(&fresh, "suites.sibling"),
        Some("reused"),
        "{fresh:#}"
    );
    assert!(
        target_row(&fresh, "suites.sibling").is_some_and(|row| row["reused"].is_null()),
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
    let (reused, reused_out) = sample.json_env(&["run", "suites.sibling"], &[LIGHT_JOBS]);
    assert_eq!(code(&reused_out), 0, "{reused:#}");
    assert_eq!(
        target_field(&reused, "suites.sibling", "status"),
        Some("passed")
    );
    assert_eq!(
        cache_state(&reused, "suites.sibling"),
        Some("reused"),
        "third unchanged run must reuse the stored pass: {reused:#}"
    );
    assert!(
        target_row(&reused, "suites.sibling").is_some_and(|row| row["reused"].is_object()),
        "third unchanged run must record a reused pass: {reused:#}"
    );
    assert!(
        !state.join("ran-fresh.marker").exists(),
        "reused third run must not re-execute the sibling command"
    );
}

/// Seven siblings, and a grace of half a second. One after another, the last would end six graces
/// after the first. Each touches its own file until it is killed, so what a loaded machine takes for
/// the rest of the run counts for nothing. The fixed queue lets all run at once on any machine.
#[test]
fn siblings_ignoring_sigterm_are_killed_after_one_grace_in_parallel() {
    const SIBLINGS: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];
    let sample = Sample::new();
    let root = sample.dir.path();
    let check = |name: &str, script: &str| {
        format!("  {name}: {{ type: test, limit: 60s, run: [sh, -c, {script:?}] }}\n")
    };
    let mut suites = String::from("paths: ['**']\ncustom:\n");
    let mut ready = String::from("true");
    for name in SIBLINGS {
        let ignores = "trap '' TERM; echo $$ > NAME.pid; touch NAME.ready; \
                       while touch NAME.alive; do sleep 0.05; done";
        suites.push_str(&check(name, &ignores.replace("NAME", name)));
        ready.push_str(&format!(" && [ -f {name}.ready ]"));
    }
    let breaks = format!(
        "i=0; until {ready}; do [ $i -lt 400 ] || exit 2; sleep 0.05; i=$((i+1)); done; \
         touch fail.at; exit 1"
    );
    suites.push_str(&check("breaker", &breaks));
    sample.config(&[("boundaries/suites.yaml", &suites)]);
    sample.machine("cpu=8 memory=1GiB");

    let (doc, out) = sample.json_env(
        &["run", "--only", "tests"],
        &[LIGHT_JOBS, FIXED_QUEUE, SHORT_RETIREMENT],
    );
    assert_eq!(code(&out), 1, "{doc:#}");
    let breaker = target_field(&doc, "suites.breaker", "status");
    assert_eq!(breaker, Some("failed"), "{doc:#}");
    let grace = Duration::from_millis(500);
    let failed = written(&root.join("fail.at"));
    let ends = SIBLINGS.map(|name| {
        let state = target_field(&doc, &format!("suites.{name}"), "state");
        assert_eq!(state, Some("fail_fast_after_exec"), "{name}: {doc:#}");
        let pid = read_pid(&root.join(format!("{name}.pid")));
        assert!(!alive(pid), "{name} must be killed at the grace");
        let end = written(&root.join(format!("{name}.alive")));
        end.duration_since(failed).unwrap_or_default()
    });
    let (first, last) = (ends.iter().min().unwrap(), ends.iter().max().unwrap());
    // The last touch comes a little before the kill.
    assert!(
        *first >= grace / 2,
        "each sibling gets its grace before SIGKILL: {ends:?}"
    );
    assert!(
        *last - *first < grace * (SIBLINGS.len() as u32 - 1),
        "the siblings share one grace: {ends:?}"
    );
}
