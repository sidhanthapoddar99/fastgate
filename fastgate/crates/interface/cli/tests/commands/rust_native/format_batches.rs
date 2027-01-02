//! A rustfmt unit splits a long list of files into calls that run at the same time.

use super::{NATIVE, fs, project, report_with_env};
use crate::common::Sample;
use serde_json::Value;

/// Enough changed files for two calls on two threads. `faults` maps a file's number to the marker
/// it holds.
fn many_files(faults: &[(usize, &str)]) -> Sample {
    let sample = project();
    fs::create_dir(sample.dir.path().join("src/many")).unwrap();
    for number in 0..120 {
        let fault = faults.iter().find(|(at, _)| *at == number);
        let marker = fault.map_or("fine", |(_, marker)| marker);
        let text = format!("pub fn item() {{}}\n// {marker}\n");
        sample.write(&format!("src/many/f{number:03}.rs"), &text);
    }
    sample
}

/// The format unit's row of a lint over the changed files, which ends with `exit`.
#[track_caller]
fn format(sample: &Sample, exit: i32, env: &[(&str, &str)]) -> Value {
    let doc = report_with_env(sample, &["run", "app.format", "--delta", "HEAD"], exit, env);
    doc["targets"][0].clone()
}

#[test]
fn two_batches_run_at_the_same_time() {
    // Without a scope of its own for each tool, only one runs at a time.
    if cfg!(target_os = "linux") && crate::common::guard_off() {
        return;
    }
    let sample = many_files(&[]);
    let meet = sample.home.path().join("meet");
    fs::create_dir(&meet).unwrap();
    let env = [("FG_FIXTURE_RUSTFMT_MEET", meet.to_str().unwrap())];
    let unit = format(&sample, 0, &env);
    assert_eq!(unit["checked"], 120, "{unit:#}");
    assert_eq!(fs::read_dir(&meet).unwrap().count(), 2, "one call a thread");
}

#[test]
fn batches_report_what_one_call_reports_and_one_thread_makes_it_one() {
    let sample = many_files(&[(110, "formatter-fault"), (5, "formatter-fault")]);
    let side_by_side = |parallel: bool| {
        let main = format!("checks: {{ limit: 15s, parallel: {parallel} }}\n");
        sample.config(&[("fastgate.yaml", &main), ("boundaries/app.yaml", NATIVE)]);
    };
    side_by_side(true);
    let batches = format(&sample, 1, &[]);
    let files: Vec<_> = batches["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|finding| finding["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["src/many/f005.rs", "src/many/f110.rs"]);

    side_by_side(false);
    let meet = sample.home.path().join("meet");
    fs::create_dir(&meet).unwrap();
    fs::write(meet.join("stands-in-for-a-second-call"), "").unwrap();
    let env = [("FG_FIXTURE_RUSTFMT_MEET", meet.to_str().unwrap())];
    let whole = format(&sample, 1, &env);
    assert_eq!(batches["findings"], whole["findings"]);
    assert_eq!(batches["checked"], whole["checked"]);
    assert_eq!(fs::read_dir(&meet).unwrap().count(), 2, "one call");
}

/// The finding of the other batch does not turn a call that failed into a verdict.
#[test]
fn a_batch_that_fails_leaves_the_unit_not_run() {
    let sample = many_files(&[(5, "formatter-fault"), (110, "formatter-crash")]);
    let unit = format(&sample, 3, &[]);
    assert_eq!(unit["status"], "not_run", "{unit:#}");
}
