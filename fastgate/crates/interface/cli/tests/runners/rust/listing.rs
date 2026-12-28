//! Each test binary's case list is asked for in parallel, and judged in the binaries' order.

use super::{project, run_output, unit};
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
    unit(
        &sample,
        "programs: [lib, tests], case-limit: 30s, parallel: true, wrap: ['./list-wrapper']",
    );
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
        ["target `rust.unit`: fork-fixture::a_list did not finish listing its tests"],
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

#[test]
fn a_replaced_test_program_names_the_later_cases() {
    let sample = project(
        r#"fn replace() {
            let file = std::env::current_exe().unwrap();
            let next = file.with_extension("replacement");
            std::fs::copy(&file, &next).unwrap();
            std::fs::rename(&next, &file).unwrap();
        }
        #[test] fn case_a() { replace() }
        #[test] fn case_b() { replace() }
        #[test] fn case_c() { replace() }
        #[test] fn case_d() { replace() }
        #[test] fn case_e() { replace() }
        #[test] fn case_f() { replace() }
        #[test] fn case_g() { replace() }
        #[test] fn case_h() { replace() }
        "#,
    );
    unit(&sample, "programs: [lib], parallel: false");
    commit(sample.dir.path(), "serial cases");
    let result = super::run(&sample, 0);
    assert_eq!(result["cases"]["passed"], 8);
    let warnings = result["diagnostics"].as_array().unwrap();
    let changed: Vec<_> = warnings.iter().filter(|d| d["code"] == "FG6051").collect();
    assert_eq!(changed.len(), 1, "{warnings:?}");
    let cause = changed[0]["cause"].as_str().unwrap();
    assert_eq!(cause.matches("case_").count(), 5, "{cause}");
    assert!(cause.contains("2 more"), "{cause}");
    assert!(cause.contains("again"), "{cause}");
}

#[test]
fn a_replacement_between_listings_is_visible_in_text() {
    let sample = project("#[test] fn listed_again() {}");
    write_script(
        &sample.dir.path().join("replace"),
        r#"#!/bin/sh
set -e
case " $* " in
  *" --list "*" --ignored "*) ;;
  *" --list "*)
    "$@"
    cp "$1" "$1.new"
    mv "$1.new" "$1"
    exit 0 ;;
esac
exec "$@"
"#,
    );
    unit(
        &sample,
        "programs: [lib], parallel: false, wrap: ['./replace']",
    );
    commit(sample.dir.path(), "rebuild after listing");
    let out = common::fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &["run", "rust.unit"],
        &[common::LIGHT_JOBS],
    );
    let shown = common::stdout(&out) + &common::stderr(&out);
    assert_eq!(common::code(&out), 0, "{shown}");
    assert!(
        shown.contains("FG6051") && shown.contains("listing"),
        "{shown}"
    );
    assert!(shown.contains("listed_again"), "{shown}");
}

#[test]
fn another_link_to_the_test_program_is_not_a_replacement() {
    let sample = project(
        r#"fn link(name: &str) {
            let file = std::env::current_exe().unwrap();
            std::fs::hard_link(&file, file.with_extension(name)).unwrap();
        }
        #[test] fn first() { link("a") }
        #[test] fn second() { link("b") }
        "#,
    );
    unit(&sample, "programs: [lib], parallel: false");
    commit(sample.dir.path(), "serial cases");
    let result = super::run(&sample, 0);
    assert_eq!(result["cases"]["passed"], 2);
    assert!(
        !result["diagnostics"].to_string().contains("FG6051"),
        "{result}"
    );
}
