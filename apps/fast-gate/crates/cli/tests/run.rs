//! `run` judges, records and reports; `times` and `plan` read what it recorded and never create a
//! home of their own.

mod common;

use common::{Sample, code, stdout};
use serde_json::Value;

/// A project file beside the sample's own, with a passing and a failing command target.
fn with_targets(s: &Sample) -> String {
    let path = s.dir.path().join("two.toml");
    let text = "[target.ok]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
                [target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n";
    std::fs::write(&path, text).expect("write");
    path.to_str().expect("UTF-8").to_owned()
}

#[test]
fn a_passing_run_is_recorded_and_times_and_plan_read_it() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "t"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(doc["cases"]["passed"], 1);
    assert_eq!(doc["queue"], "none", "no queue is said, never left out");

    let (times, out) = s.json(&["times"]);
    assert_eq!(code(&out), 0);
    assert_eq!(times["cases"][0]["case_id"], "t");
    assert_eq!(times["cases"][0]["runs"], 1);

    let (plan, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 0);
    let last: &Value = &plan["targets"][0]["last_time"];
    assert_eq!(last["runs"], 1, "{plan}");
}

#[test]
fn a_failing_case_exits_1_with_its_cause_and_a_rerun() {
    let s = Sample::new();
    let config = with_targets(&s);
    let (doc, out) = s.json(&["run", "--config", &config]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let failures = doc["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 1, "{doc}");
    assert_eq!(failures[0]["case"], "bad");
    assert_eq!(failures[0]["rerun"], "fast-gate run bad --filter bad");
    let codes: Vec<&str> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"FG6010"), "{codes:?}");
}

#[test]
fn nothing_changed_exits_3_and_an_unknown_target_exits_2() {
    let s = Sample::new();
    let (doc, out) = s.json(&["run", "--changed", "main"]);
    assert_eq!(code(&out), 3);
    assert_eq!(doc["diagnostics"][0]["code"], "FG6026");
    let (doc, out) = s.json(&["run", "tt"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG6029");
}

#[test]
fn a_filter_must_match_a_command_targets_name() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--filter", "nope"]);
    assert_eq!(code(&out), 2);
}

#[test]
fn plan_and_times_create_no_home() {
    let s = Sample::new();
    for args in [&["plan"][..], &["times"]] {
        let out = s.run(args);
        assert_eq!(code(&out), 0, "{args:?}");
    }
    assert!(
        !s.home.path().join("fastgate").exists(),
        "reading the history created the home"
    );
}
