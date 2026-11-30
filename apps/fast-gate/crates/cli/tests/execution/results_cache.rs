use crate::common::{Sample, code, stdout};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn delta_runs_targets_without_observed_evidence_and_keeps_the_explanation() {
    let s = Sample::new();
    let (changed, first) = s.json(&["run", "--changed", "HEAD~1"]);
    let (delta, next) = s.json(&["run", "--delta", "HEAD~1"]);
    assert_eq!(code(&first), 0, "{}", stdout(&first));
    assert_eq!(code(&next), 0, "{}", stdout(&next));
    assert_eq!(changed["base"], delta["base"]);
    assert_eq!(delta["targets"][0]["status"], "passed");
    assert_eq!(
        delta["cache"],
        json!([{
            "target": "t",
            "decision": "unkeyable",
            "why": "the target has no verified protected execution view"
        }])
    );
    let dir = Path::new(delta["run_dir"].as_str().expect("run dir"));
    let bytes = std::fs::read(dir.join("cache.json")).expect("retained explanation");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).expect("json"),
        delta["cache"]
    );
}

#[test]
fn rerun_and_filtered_runs_bypass_reuse() {
    let s = Sample::new();
    for extra in [vec!["--rerun"], vec!["--no-cache"], vec!["--case", "t"]] {
        let (doc, out) = s.json(&[vec!["run", "t"], extra].concat());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "bypassed");
        assert_eq!(doc["targets"][0]["status"], "passed");
    }
}

#[test]
fn landing_explicitly_bypasses_result_reuse() {
    let s = Sample::new();
    let out = s.run_env(&["run", "t", "--json"], &[("CTL_MERGE", "1")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("run document");
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(
        doc["cache"][0],
        json!({
            "target": "t",
            "decision": "bypassed",
            "why": "landing checks use the full selection"
        })
    );
}

#[test]
fn why_shows_the_reason_even_with_only_summary_output() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--quiet", "--why"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(stdout(&out).contains("cache t — the target has no verified protected execution view"));
}
