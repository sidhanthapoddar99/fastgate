//! A Go target's key asks Go for its release, its settings and its list of packages before the run,
//! and again after it, before a pass is stored. The list is the slow one. It is kept while no file
//! of the checkout moved and the release and the settings say the same.

use super::{project, run};
use crate::common::target;
use serde_json::Value;
use std::fs;

const PASSES: &str = "package fixture\nimport \"testing\"\nfunc TestGood(t *testing.T) {}\n";

/// How many questions the worker asked its tools before `go test` started, and after it ended.
fn asked(doc: &Value) -> (usize, usize) {
    let stages = doc["stages"].as_array().expect("stages");
    let span = |stage: &Value| {
        let at = |name: &str| stage[name].as_f64().expect("a time");
        (at("start_ms"), at("end_ms"))
    };
    let test = stages.iter().find(|stage| stage["name"] == "go_test");
    let (start, end) = span(test.expect("go test ran"));
    let probes = stages
        .iter()
        .filter(|stage| stage["name"] == "cache_tool_probe" && stage["process"] == "worker");
    let times: Vec<_> = probes.map(span).collect();
    let before = times.iter().filter(|(_, ended)| *ended <= start).count();
    let after = times.iter().filter(|(began, _)| *began >= end).count();
    (before, after)
}

fn why(doc: &Value) -> String {
    target(doc, "go")["cache"]["why"].to_string()
}

#[test]
fn the_list_from_before_the_run_keys_the_pass_it_stores() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    for test in [PASSES, &PASSES.replace("Good", "Better")] {
        fs::write(dir.join("fixture_test.go"), test).expect("test");
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        let (before, after) = asked(&doc);
        assert!(before >= 3, "{doc}");
        assert_eq!(after, before - 1, "{}", doc["stages"]);
        let test_lists = doc["stages"]
            .as_array()
            .expect("stages")
            .iter()
            .filter(|stage| stage["name"] == "test_list")
            .count();
        assert_eq!(
            test_lists, 0,
            "runner should reuse the keyer's bounded go list answer: {}",
            doc["stages"]
        );
        assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
    }
}

#[test]
fn a_file_written_during_the_run_asks_for_the_list_again_and_stores_no_pass() {
    let writes = "package fixture\nimport (\"os\"; \"testing\")\n\
                  func TestWrites(t *testing.T) { os.WriteFile(\"made.txt\", nil, 0o600) }\n";
    let sample = project(writes);
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(after, before, "{}", doc["stages"]);
    assert!(!why(&doc).contains("stored"), "{doc}");
}
