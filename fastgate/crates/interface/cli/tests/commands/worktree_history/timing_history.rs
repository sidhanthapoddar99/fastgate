use crate::common::{LIGHT_JOBS, Sample, code};
use serde_json::Value;
use std::{fmt::Write, fs};

/// About what ruff, pydantic and Polly have.
#[test]
fn a_large_suite_keeps_its_timing_history() {
    let sample = junit_sample(&["api.unit"], 12_000, "");
    let run = run(&sample, &["api.unit"], 12_000);
    assert_eq!(
        run["diagnostics"].as_array().map(Vec::len),
        Some(0),
        "{:#}",
        run["diagnostics"]
    );
    let (status, _) = sample.json(&["status"]);
    assert_eq!(
        status["worktree"]["targets"]["api.unit"]["status"],
        "passed"
    );
}

#[test]
fn timing_history_warns_when_the_worker_report_cannot_carry_it() {
    let sample = junit_sample(&["api.unit"], 12_000, &"long_".repeat(300));
    let run = run(&sample, &["api.unit"], 12_000);
    assert_omitted(&sample, &run, "worker report limit", 1);
}

#[test]
fn timing_history_warns_when_the_combined_budget_cannot_hold_it() {
    let sample = junit_sample(&["api.a", "api.b", "api.c"], 5_000, &"long_".repeat(200));
    let run = run(&sample, &["api.a", "api.b", "api.c"], 15_000);
    assert_omitted(&sample, &run, "combined timing limit", 1);
}

/// `name` is in the name of every case, to make it long.
fn junit_sample(targets: &[&str], count: usize, name: &str) -> Sample {
    let sample = crate::queue::sample();
    let root = sample.dir.path();
    let mut xml = String::from("<testsuite name=\"timing\">");
    for index in 0..count {
        write!(
            xml,
            "<testcase name=\"case_{index:05}_timing_history{name}\" time=\"0.0001\"/>"
        )
        .unwrap();
    }
    xml.push_str("</testsuite>");
    fs::write(root.join("cases.xml"), xml).unwrap();
    let mut api = String::from("paths: ['**']\ncustom:\n");
    for target in targets {
        let name = target.strip_prefix("api.").expect("a check of `api`");
        writeln!(
            api,
            "  {name}: {{ type: test, reads: [], report: junit, \
             run: [/bin/sh, -ec, 'cat cases.xml > \"$FASTGATE_JUNIT\"'] }}"
        )
        .unwrap();
    }
    sample.config(&[("boundaries/api.yaml", &api)]);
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
