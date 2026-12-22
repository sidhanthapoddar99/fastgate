//! A service killed at its memory limit fails the test it served, and the message names the key.
use super::*;

/// The words that tell fastgate a service was killed for memory.
const KILL: &str = "echo \"the server was killed for memory at 64 MiB\"";
const NAMED: [&str; 3] = ["`web`", "killed for memory", "`memory`"];

/// Runs `a` against `recipe`. The run must fail with the line that names the resource, its limit
/// and its key, and store no pass.
fn fails_and_stores_nothing(recipe: &str, targets: &[&str]) {
    with_fixture(recipe, |p, log, env| {
        let args = [&["run"], targets, &["--json"]].concat();
        for runs in 1..=2 {
            let (doc, out) = p.json(&args, env);
            assert!(!out.status.success(), "{doc:#}");
            let said = doc["diagnostics"].to_string();
            for word in NAMED.iter().chain(&["64.0 MiB"]) {
                assert!(said.contains(word), "{word} in {said}");
            }
            let ran = fs::read_to_string(log).unwrap().lines().count();
            assert_eq!(ran, runs * targets.len(), "no pass was stored: {doc:#}");
        }
        let (left, out) = p.json(&["resources", "status", "--json"], env);
        assert!(out.status.success(), "{left}");
        let rows = left["resources"].as_array().unwrap();
        assert!(rows.is_empty(), "the copy was given back: {left}");
    });
}

fn with_stop(step: &str) -> String {
    let stop = format!("stop:\n  - run: [sh, -c, '{step}']\n");
    format!("memory: 64MiB\n{}", PRIVATE.replace("stop: []\n", &stop))
}

#[test]
fn a_stop_that_reports_a_kill_retires_the_copy_and_fails_a_passing_test() {
    fails_and_stores_nothing(&with_stop(KILL), &["a"]);
}

#[test]
fn a_shared_service_that_was_killed_fails_the_clients_of_its_run() {
    let shared = format!("share: run\n{}", with_stop(KILL));
    fails_and_stores_nothing(&shared, &["a", "b"]);
}

#[test]
fn a_stop_that_prints_something_else_changes_nothing() {
    with_fixture(&with_stop("echo done"), |p, _, env| {
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let (doc, _) = p.json(&["run", "a", "--json"], env);
        common::assert_reused(&doc, &["a"]);
    });
}

#[test]
fn a_start_that_fails_after_a_kill_names_the_key() {
    let step = format!("  - run: [sh, -c, '{KILL} >&2; exit 1']\n");
    for memory in ["memory: 64MiB\n", ""] {
        let recipe = format!(
            "{memory}{}",
            PRIVATE.replace("start:\n", &format!("start:\n{step}"))
        );
        with_fixture(&recipe, |p, log, env| {
            let (doc, out) = p.json(&["run", "a", "--json"], env);
            assert!(!out.status.success() && !log.exists(), "{doc:#}");
            let said = doc["diagnostics"].to_string();
            for word in NAMED {
                assert!(said.contains(word), "{word} in {said}");
            }
            assert_eq!(
                said.contains("sets `memory` to 64.0 MiB"),
                !memory.is_empty()
            );
        });
    }
}
