//! A test whose process crashes failed. One that something outside killed has no result.
#![cfg(unix)]

use super::rust::project;
use crate::common::{LIGHT_JOBS, Sample, code, commit, fixture, write_script};
use serde_json::Value;

/// The run's exit, each case that did not pass with its reason, and what it was told.
fn run(sample: &Sample, target: &str) -> (i32, Vec<(String, String)>, Value) {
    let out = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &["run", target, "--no-fail-fast", "--json"],
        &[LIGHT_JOBS],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("the run's document");
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    let rows = doc["failures"].as_array().into_iter().flatten();
    let mut rows: Vec<_> = rows
        .map(|row| (text(row, "case"), text(row, "why")))
        .collect();
    rows.sort();
    (code(&out), rows, doc)
}

fn failed(case: &str) -> (String, String) {
    (case.to_owned(), "failed".to_owned())
}

/// A test that a signal from outside ended, which the test sends itself here.
const KILLED: &str = "let me = std::process::id().to_string(); \
    std::process::Command::new(\"kill\").args([\"-KILL\", &me]).status().unwrap(); \
    std::thread::park();";

#[test]
fn a_rust_test_that_crashes_failed() {
    let sample = project(
        "#[test] fn aborts() { std::process::abort() }\n\
         #[test] fn exits() { std::process::exit(3) }\n\
         #[test] fn overflows() { fn f(n: u64) -> u64 { std::hint::black_box([n; 99]); f(n + 1) + 1 } f(0); }\n\
         #[test] fn passes() {}\n",
    );
    let (exit, rows, doc) = run(&sample, "rust");
    assert_eq!(exit, 1, "{doc:#}");
    let names = ["aborts", "exits", "overflows"];
    let names = names.map(|name| failed(&format!("fork-fixture {name}")));
    assert_eq!(rows, names, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc:#}");
    let said = doc["failures"].to_string();
    for words in ["SIGABRT", "exited 3", "overflowed its stack"] {
        assert!(said.contains(words), "{words}: {doc:#}");
    }
}

#[test]
fn a_rust_test_that_something_killed_has_no_result() {
    let sample = project(&format!("#[test] fn killed() {{ {KILLED} }}\n"));
    let (exit, rows, doc) = run(&sample, "rust");
    assert_eq!(exit, 3, "{doc:#}");
    assert_eq!(rows[0].1, "no_result", "{doc:#}");
    assert!(
        doc["diagnostics"].to_string().contains("SIGKILL"),
        "{doc:#}"
    );
}

#[test]
fn a_command_that_crashes_failed_and_one_that_is_killed_has_no_result() {
    let sample = Sample::new();
    let root = sample.dir.path();
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            "[target.whole]\nrunner = 'command'\ncommand = ['./dies.sh']\n\
         [target.files]\nrunner = 'command'\n\
         per-file = { files = ['*.spec'], command = ['./dies.sh', '{file}'] }\n\
         [target.reports]\nrunner = 'command'\njunit = true\n\
         per-file = { files = ['*.spec'], command = ['./dies.sh', '{file}'] }\n",
        ),
    );
    sample.write("a.spec", "");
    for (signal, want, why) in [("ABRT", 1, "failed"), ("KILL", 3, "no_result")] {
        write_script(
            &root.join("dies.sh"),
            &format!("#!/bin/sh\nkill -{signal} $$\n"),
        );
        commit(root, signal);
        for (target, case) in [
            ("whole", "whole"),
            ("files", "a.spec"),
            ("reports", "a.spec"),
        ] {
            let (exit, rows, doc) = run(&sample, target);
            assert_eq!(exit, want, "{target} {signal}: {doc:#}");
            assert_eq!(rows[0].0, case, "{doc:#}");
            // The whole command is the target, whose own fault says that its failure proves nothing.
            if target != "whole" {
                assert_eq!(rows[0].1, why, "{target} {signal}: {doc:#}");
            }
            let named = doc.to_string().contains(&format!("SIG{signal}"));
            assert!(
                named || target == "reports" && want == 3,
                "{target}: {doc:#}"
            );
        }
    }
}
