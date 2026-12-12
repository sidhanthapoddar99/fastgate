//! Each test binary's case list is asked for in parallel, and judged in the binaries' order.

use super::{project, run, run_output};
use crate::common::{self, Sample};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// A crate with four test binaries: its library and three integration tests.
fn four_binaries(wrapper: &str) -> Sample {
    let sample = project("#[test] fn in_lib() {}");
    let root = sample.dir.path();
    fs::create_dir(root.join("tests")).unwrap();
    for name in ["a_list", "b_list", "c_list"] {
        fs::write(
            root.join(format!("tests/{name}.rs")),
            "#[test] fn listed() {}\n#[test] #[ignore] fn waits() {}\n",
        )
        .unwrap();
    }
    let script = root.join("list-wrapper");
    let trace = root.join("listing-trace");
    fs::write(
        &script,
        wrapper.replace("TRACE", &trace.display().to_string()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        root.join("fastgate.toml"),
        "[target.rust]\nrunner = 'rust'\nlib = true\ntests = true\nbudget = '30s'\n\
         threads = 4\nwrap = ['./list-wrapper']\n",
    )
    .unwrap();
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "four test binaries"]);
    sample
}

#[test]
fn listing_calls_of_several_binaries_overlap() {
    let sample = four_binaries(
        r#"#!/bin/sh
case " $* " in
*" --list "*)
    start=$(date +%s%N)
    /bin/sleep 0.4
    "$@"
    status=$?
    printf '%s %s\n' "$start" "$(date +%s%N)" >> TRACE
    exit "$status" ;;
esac
exec "$@"
"#,
    );
    let result = run(&sample, 0);
    let cases = &result["targets"][0]["cases"];
    assert_eq!(cases["passed"], 4, "{result}");
    assert_eq!(cases["skipped"], 3, "{result}");
    let trace = fs::read_to_string(sample.dir.path().join("listing-trace")).unwrap();
    let mut calls: Vec<(u128, u128)> = trace
        .lines()
        .map(|line| {
            let (start, end) = line.split_once(' ').unwrap();
            (start.parse().unwrap(), end.parse().unwrap())
        })
        .collect();
    assert_eq!(calls.len(), 8, "two listing calls per binary: {trace}");
    calls.sort_unstable();
    let overlapping = calls.windows(2).any(|pair| pair[1].0 < pair[0].1);
    assert!(overlapping, "no two listing calls ran at once: {trace}");
}

#[test]
fn a_failed_listing_reports_the_first_binary_in_order_as_before() {
    // The later binary fails at once and the earlier one only after a pause, so the fault
    // reported follows the binaries' order, not the order the calls ended in.
    let sample = four_binaries(
        r#"#!/bin/sh
case " $* " in
*"/b_list-"*" --list "*)
    /bin/sleep 0.3
    echo "listing refused for b_list" >&2
    exit 1 ;;
*"/c_list-"*" --list "*)
    echo "listing refused for c_list" >&2
    exit 1 ;;
esac
exec "$@"
"#,
    );
    let out = run_output(&sample, &[]);
    let result: Value = serde_json::from_slice(&out.stdout).expect("JSON run receipt");
    assert_eq!(common::code(&out), 3, "{result}");
    let messages: Vec<_> = result["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|note| note["severity"] == "error")
        .filter_map(|note| note["cause"].as_str())
        .collect();
    assert_eq!(
        messages,
        ["target `rust`: fork-fixture::b_list did not finish listing its tests"],
        "{result}"
    );
    let log = result["targets"][0]["log"].as_str().expect("target log");
    let log = fs::read_to_string(log).unwrap();
    assert!(log.contains("listing refused for b_list"), "{log}");
    assert!(!log.contains("listing refused for c_list"), "{log}");
}

#[test]
fn a_failed_listing_stops_a_later_listing_already_running() {
    // a_list fails only once b_list's listing runs, and b_list's listing would take 30 s, so the
    // fault comes at once only when the running later listing is stopped.
    let sample = four_binaries(
        r#"#!/bin/sh
case " $* " in
*"/a_list-"*" --list "*)
    i=0
    while [ ! -e TRACE-b-started ] && [ "$i" -lt 400 ]; do
        /bin/sleep 0.05
        i=$((i + 1))
    done
    echo "listing refused for a_list" >&2
    exit 1 ;;
*"/b_list-"*" --list "*)
    : > TRACE-b-started
    /bin/sleep 30
    echo "b_list listing finished" >> TRACE
    exec "$@" ;;
esac
exec "$@"
"#,
    );
    let started = std::time::Instant::now();
    let out = run_output(&sample, &[]);
    let took = started.elapsed();
    let result: Value = serde_json::from_slice(&out.stdout).expect("JSON run receipt");
    assert_eq!(common::code(&out), 3, "{result}");
    let messages: Vec<_> = result["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|note| note["severity"] == "error")
        .filter_map(|note| note["cause"].as_str())
        .collect();
    assert_eq!(
        messages,
        ["target `rust`: fork-fixture::a_list did not finish listing its tests"],
        "{result}"
    );
    let root = sample.dir.path();
    assert!(
        root.join("listing-trace-b-started").exists(),
        "b_list's listing never ran beside a_list's: {result}"
    );
    assert!(
        !root.join("listing-trace").exists(),
        "b_list's listing ran to its end after a_list's failed"
    );
    assert!(took.as_secs() < 20, "the fault took {took:?}");
}
