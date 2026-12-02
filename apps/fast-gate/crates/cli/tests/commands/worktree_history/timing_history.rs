use crate::common::{LIGHT_JOBS, Sample, code, git};
use serde_json::Value;
use std::{fmt::Write, fs};

#[test]
fn timing_history_warns_when_the_worker_report_cannot_carry_it() {
    let sample = junit_sample(&["t"], 12_000);
    let run = run(&sample, &["t"], 12_000);
    assert_omitted(&sample, &run, "worker report limit", 1);
}

#[test]
fn timing_history_warns_when_the_combined_budget_cannot_hold_it() {
    let sample = junit_sample(&["a", "b", "c"], 5_000);
    let run = run(&sample, &["a", "b", "c"], 15_000);
    assert_omitted(&sample, &run, "combined timing limit", 1);
}

fn junit_sample(targets: &[&str], count: usize) -> Sample {
    let sample = crate::queue::sample();
    let root = sample.dir.path();
    let mut xml = String::from("<testsuite name=\"timing\">");
    for index in 0..count {
        write!(
            xml,
            "<testcase name=\"case_{index:05}_timing_history\" time=\"0.0001\"/>"
        )
        .unwrap();
    }
    xml.push_str("</testsuite>");
    fs::write(root.join("cases.xml"), xml).unwrap();
    let config = targets
        .iter()
        .map(|target| {
            format!(
                r#"
[target.{target}]
runner = "command"
junit = true
command = ["/bin/sh", "-ec", 'cat cases.xml > "$FASTGATE_JUNIT"']
"#
            )
        })
        .collect::<String>();
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    sample
}

fn run(sample: &Sample, targets: &[&str], count: usize) -> Value {
    let args: Vec<_> = std::iter::once("run")
        .chain(targets.iter().copied())
        .collect();
    let (run, output) = sample.json_env(&args, &[LIGHT_JOBS]);
    assert_eq!(code(&output), 0, "{run}");
    assert_eq!(run["cases"]["passed"], count);
    run
}

fn assert_omitted(sample: &Sample, run: &Value, reason: &str, omitted: usize) {
    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    let latest = status["worktree"]["targets"].as_object().unwrap();
    let missing: Vec<_> = latest
        .iter()
        .filter(|(_, row)| row.is_null())
        .map(|(target, _)| target)
        .collect();
    assert_eq!(missing.len(), omitted, "{status}");
    assert!(
        latest
            .values()
            .all(|row| row.is_null() || row["status"] == "passed"),
        "{status}"
    );
    for target in missing {
        let named = format!("target `{target}`");
        assert!(
            run["diagnostics"].as_array().unwrap().iter().any(|diag| {
                diag["code"] == "FG5019"
                    && diag["severity"] == "warning"
                    && diag["cause"]
                        .as_str()
                        .is_some_and(|cause| cause.contains(reason) && cause.contains(&named))
            }),
            "missing timing history for {target} had no warning: {run}"
        );
    }
}

#[test]
fn rejected_audit_timing_history_has_no_pass_without_a_head() {
    let sample = crate::queue::sample();
    git(sample.dir.path(), &["update-ref", "-d", "refs/heads/main"]);
    let (audit, output) = sample.json_env(&["audit", "t"], &[LIGHT_JOBS]);
    assert_eq!(code(&output), 3, "{audit}");
    assert!(
        audit.to_string().contains("HEAD was missing or changed"),
        "{audit}"
    );
    let (status, output) = sample.json(&["status"]);
    assert_eq!(code(&output), 0, "{status}");
    assert!(status["worktree"]["targets"]["t"].is_null(), "{status}");
}
