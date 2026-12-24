//! Each test binary's case list is asked for in parallel, and judged in the binaries' order.

use super::{project, run_output};
use crate::common::{self, Sample, commit, write_script};
use serde_json::Value;
use std::fs;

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
    write_script(
        &script,
        &wrapper.replace("TRACE", &trace.display().to_string()),
    );
    crate::common::write_project(
        root.join("fastgate.toml"),
        "[target.rust]\nrunner = 'rust'\nlib = true\ntests = true\nbudget = '30s'\n\
         parallel = true\nwrap = ['./list-wrapper']\n",
    )
    .unwrap();
    commit(root, "four test binaries");
    sample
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
    echo "listing of b_list begins" >&2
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
    let log = result["targets"][0]["log"].as_str().expect("target log");
    let log = fs::read_to_string(log).unwrap();
    assert!(log.contains("listing refused for a_list"), "{log}");
    assert!(!log.contains("listing of b_list"), "{log}");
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
