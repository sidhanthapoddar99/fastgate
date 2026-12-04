//! End-to-end proofs that the supervisor can credit all three work rungs without a lane.

mod compaction;
mod coverage;
mod fixture;
mod hook_wait;
mod interruption;
mod sampling;
mod tree_credit;

use super::{guard_off, statuses};
use crate::common::{Sample, code, warm::settle_inputs};
use fixture::{
    cache, cache_files, project, queue_logs, queue_sequence, run, run_env, traced, warm,
};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const ALL: &[&str] = &["--all"];
const FRESH: &[&str] = &["--all", "--no-cache"];

#[test]
fn a_warmed_ladder_needs_no_grant_worker_tool_or_store_write() {
    if guard_off() {
        return;
    }
    let sample = project(false);
    settle_inputs(&sample, &[]);
    let before_cold = queue_sequence(&sample);
    let cold = run(&sample, ALL, 0);
    assert!(queue_sequence(&sample) > before_cold, "{cold}");
    assert_lane(&cold, ["passed"; 4]);
    assert_eq!(cache(&cold, 2)["decision"], "miss", "{cold}");
    warm(&sample, ALL);

    let logs = queue_logs(&sample);
    let sequence = queue_sequence(&sample);
    let inputs = cache_files(&sample);
    let (hit, calls) = traced(&sample, ALL);
    assert_all_hit(&hit);
    assert!(hit["lease"].is_null(), "{hit}");
    assert!(hit["phases"]["hook_grant_ms"].is_null(), "{hit}");
    assert!(hit["phases"]["hook_body_ms"].is_null(), "{hit}");
    assert_no_lane(&calls);
    assert_eq!(queue_logs(&sample), logs);
    assert_eq!(queue_sequence(&sample), sequence);
    assert_eq!(cache_files(&sample), inputs);
    assert_schema(&sample, &hit);

    measure_repeated_hits(&sample);
    assert_bypasses(&sample, &hit);
}

fn measure_repeated_hits(sample: &Sample) {
    for round in 1..=3 {
        let started = Instant::now();
        let hit = run(sample, ALL, 0);
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_all_hit(&hit);
        println!(
            "all-hit repeat {round}: {elapsed_ms:.1} ms wall, phases {}",
            hit["phases"]
        );
    }
}

fn assert_bypasses(sample: &Sample, hit: &Value) {
    for (flags, extra) in [
        (FRESH, &[][..]),
        (&["--all", "--rerun"], &[][..]),
        (ALL, &[("CTL_MERGE", "1")][..]),
    ] {
        let fresh = run_env(sample, flags, 0, extra);
        assert_lane(&fresh, ["passed"; 4]);
        assert!(
            fresh["rungs"][0]["details"]["cache"]
                .as_array()
                .unwrap()
                .iter()
                .all(|note| note["decision"] == "bypassed"),
            "{fresh}"
        );
        for rung in 1..3 {
            assert_eq!(cache(&fresh, rung)["decision"], "bypassed", "{fresh}");
        }
        assert_same_verdicts(hit, &fresh);
    }
}

#[test]
fn a_test_miss_keeps_lane_failure_order_and_skips_the_hook() {
    if guard_off() {
        return;
    }
    let sample = project(true);
    warm(&sample, ALL);
    fs::write(sample.dir.path().join("verdict.txt"), "fail\n").unwrap();
    settle_inputs(&sample, &[]);
    let miss = run(&sample, ALL, 1);
    assert_lane(&miss, ["passed", "passed", "failed", "not-run"]);
    assert_eq!(cache(&miss, 2)["decision"], "miss", "{miss}");
    assert_eq!(
        cache(&miss, 2)["why"],
        "the failing test refused its recorded key",
        "{miss}"
    );
    assert_same_verdicts(&miss, &run(&sample, FRESH, 1));
}

#[test]
fn only_the_hook_gets_a_grant_on_a_warmed_ladder() {
    if guard_off() {
        return;
    }
    let sample = project(true);
    warm(&sample, ALL);
    let logs = queue_logs(&sample);
    let sequence = queue_sequence(&sample);
    let inputs = cache_files(&sample);
    let (hit, calls) = traced(&sample, ALL);
    assert_all_hit(&hit);
    assert_no_lane(&calls);
    assert_hook(&sample, &hit, &logs);
    // One ticket takes a sequence number and its grant takes a second. Its unique log names
    // the same run as the gate report.
    assert_eq!(queue_sequence(&sample), sequence + 2);
    assert_eq!(cache_files(&sample), inputs);
    assert_schema(&sample, &hit);

    // Change the hook's result without changing the inputs of the three checked rungs.
    fs::write(sample.dir.path().join(".git/refuse-hook"), "").unwrap();
    let failure = run(&sample, ALL, 1);
    assert_all_hit(&failure);
    assert_eq!(statuses(&failure), ["passed", "passed", "passed", "failed"]);
    let fresh = run(&sample, FRESH, 1);
    assert_same_verdicts(&failure, &fresh);
}

#[test]
fn no_selected_work_keeps_the_same_rows_without_a_grant() {
    if guard_off() {
        return;
    }
    let sample = project(false);
    let doc = run(&sample, &["--changed"], 0);
    assert_eq!(queue_sequence(&sample), 0);
    let fresh = run(&sample, &["--changed", "--no-cache"], 0);
    let expected = ["no-work", "no-work", "no-work", "passed"];
    assert_lane(&fresh, expected);
    assert_eq!(statuses(&doc), expected, "{doc}");
    assert!(doc["lease"].is_null(), "{doc}");
    assert!(doc["phases"].is_object(), "{doc}");
    assert_same_verdicts(&doc, &fresh);
}

fn assert_lane(doc: &Value, expected: [&str; 4]) {
    assert_eq!(statuses(doc), expected, "{doc}");
    assert!(doc.get("phases").is_none(), "{doc}");
    assert!(doc["lease"].is_string(), "{doc}");
}

fn assert_all_hit(doc: &Value) {
    assert!(doc["phases"].is_object(), "{doc}");
    for rung in 0..3 {
        assert_eq!(cache(doc, rung)["decision"], "hit", "{doc}");
    }
    let test = cache(doc, 2);
    assert_eq!(test["lane"], "operational", "{doc}");
    assert!(test["validate_ms"].is_u64(), "{doc}");
}

fn assert_no_lane(calls: &str) {
    for unexpected in ["\"__run\"", "/ruff\"", "/tsc\"", "/verify-suite\""] {
        assert!(!calls.contains(unexpected), "{unexpected} ran:\n{calls}");
    }
}

fn assert_hook(sample: &Sample, doc: &Value, earlier: &BTreeSet<PathBuf>) {
    assert_eq!(statuses(doc), ["passed"; 4], "{doc}");
    let check = &doc["rungs"][3];
    let log = Path::new(check["details"]["hook_log"].as_str().unwrap());
    let lease = doc["lease"].as_str().expect("the hook's lease");
    assert_eq!(
        queue_logs(sample)
            .difference(earlier)
            .map(PathBuf::as_path)
            .collect::<Vec<_>>(),
        [log]
    );
    assert!(
        log.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&format!("{lease}+"))
    );
    assert_eq!(
        fs::read_to_string(log).unwrap().lines().next(),
        Some("gate hook saw all")
    );
    assert!(doc["phases"]["hook_grant_ms"].is_u64(), "{doc}");
    assert!(doc["phases"]["hook_body_ms"].is_u64(), "{doc}");
    assert_eq!(
        doc["phases"]["hook_body_ms"], check["details"]["hook_body_ms"],
        "{doc}"
    );
    assert!(
        check["elapsed_ms"].as_u64().unwrap() >= check["details"]["hook_body_ms"].as_u64().unwrap(),
        "{doc}"
    );
}

fn assert_same_verdicts(left: &Value, right: &Value) {
    for key in [
        "command",
        "mode",
        "base_ref",
        "base",
        "root",
        "ok",
        "exit_code",
    ] {
        assert_eq!(left[key], right[key], "{key}\n{left}\n{right}");
    }
    assert_eq!(statuses(left), statuses(right), "{left}\n{right}");
    assert_eq!(check_codes(left), check_codes(right), "{left}\n{right}");
    for rung in 0..4 {
        assert_eq!(
            left["rungs"][rung]["exit_code"],
            right["rungs"][rung]["exit_code"]
        );
    }
    for rung in 0..2 {
        let unit = |doc: &Value| doc["rungs"][rung]["details"]["units"][0].clone();
        for key in [
            "name", "tool", "status", "version", "files", "checked", "findings", "problems",
        ] {
            assert_eq!(unit(left)[key], unit(right)[key], "{key}\n{left}\n{right}");
        }
    }
    let test = |doc: &Value| doc["rungs"][2]["details"].clone();
    assert_eq!(test(left)["cases"], test(right)["cases"], "{left}\n{right}");
    for key in ["name", "status", "cases"] {
        assert_eq!(
            test(left)["targets"][0][key],
            test(right)["targets"][0][key],
            "{key}\n{left}\n{right}"
        );
    }
}

fn check_codes(doc: &Value) -> Vec<(&Value, &Value)> {
    doc["rungs"][3]["details"]["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|finding| (&finding["code"], &finding["severity"]))
        .collect()
}

fn assert_schema(sample: &Sample, doc: &Value) {
    let (schema, out) = sample.json(&["schema", "gate"]);
    assert_eq!(code(&out), 0, "{schema}");
    let validator = jsonschema::validator_for(&schema["schema"]).unwrap();
    let errors: Vec<String> = validator.iter_errors(doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}\n{doc}");
}
