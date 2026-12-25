//! `fastgate last` after a run that kept no report. An older green report must never read as the
//! newest result.

use crate::common::busy::until_beside;
use crate::common::interrupt::interrupt_when_ready;
use crate::common::{LIGHT_JOBS, Sample, code, conforms, guard_off, stderr, stdout};
use serde_json::Value;
use std::{fs, process::Stdio};

/// The words of the check `api.unit`.
const GREEN: &str = "['true']";
const WAITS: &str = "[sh, -c, touch .git/ready; sleep 5]";

/// Gives the sample one check, which runs these words.
fn running(sample: &Sample, words: &str) {
    let api =
        format!("paths: ['**']\ncustom:\n  unit: {{ type: test, run: {words}, reads: [] }}\n");
    sample.config(&[
        ("fastgate.yaml", "gate: { without: [lint, typecheck] }\n"),
        ("boundaries/api.yaml", &api),
    ]);
}

/// A sample whose newest report is green.
fn green() -> (Sample, Value) {
    let sample = Sample::new();
    running(&sample, GREEN);
    let (run, out) = sample.json(&["run", "api.unit"]);
    assert_eq!(code(&out), 0, "{run:#}");
    let (last, out) = sample.json(&["last"]);
    assert_eq!(code(&out), 0, "{last:#}");
    assert!(last["newer"].is_null(), "{last:#}");
    (sample, run["run_id"].clone())
}

/// What `last` says of the newer run: its first line and its JSON, with and without `--failed`.
fn newer(sample: &Sample, older: &Value) -> (String, Value) {
    let (doc, out) = sample.json(&["last", "--failed"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(doc["last"].is_null() && doc["newer"].is_object(), "{doc:#}");
    let (doc, out) = sample.json(&["last"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    assert_eq!(doc["ok"], false);
    assert_eq!(&doc["last"]["report"]["run_id"], older, "{doc:#}");
    conforms(sample, &["last"], &doc);
    let out = sample.run(&["last"]);
    assert_eq!(code(&out), 3);
    let first = stdout(&out).lines().next().unwrap().to_owned();
    (first, doc["newer"].clone())
}

#[test]
fn last_names_a_newer_run_or_gate_that_still_runs_or_was_killed() {
    if guard_off() {
        return;
    }
    for args in [&["run", "api.unit", "--headless"][..], &["gate", "--all"]] {
        let (sample, older) = green();
        running(&sample, WAITS);
        let mut child = sample
            .command()
            .args(args)
            .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let ready = sample.dir.path().join(".git/ready");
        until_beside(&mut child, "the test ran", || ready.exists());
        let (text, doc) = newer(&sample, &older);
        assert!(text.contains("still runs"), "{text}");
        assert_eq!(
            (&doc["command"], &doc["running"]),
            (&args[0].into(), &true.into())
        );

        child.kill().unwrap();
        child.wait().unwrap();
        let (text, doc) = newer(&sample, &older);
        assert!(
            text.starts_with(&format!("A newer {} started ", args[0])),
            "{text}"
        );
        assert!(text.contains("left no report"), "{text}");
        assert_eq!(doc["running"], false);
        assert!(doc["exit_code"].is_null(), "{doc}");

        // The next run that keeps its report is the newest again.
        running(&sample, GREEN);
        let (last, out) = {
            let out = sample.run_env(args, &[LIGHT_JOBS]);
            assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
            sample.json(&["last"])
        };
        assert_eq!(code(&out), 0, "{last:#}");
        assert_eq!(last["last"]["report"]["command"], args[0]);
    }
}

#[test]
fn last_names_a_newer_run_that_ended_before_its_log_opened() {
    let (sample, older) = green();
    let outside = sample.dir.path().join("outside.log");
    let out = sample.run(&["run", "api.unit", "--log", outside.to_str().unwrap()]);
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    let (text, doc) = newer(&sample, &older);
    assert!(
        text.contains("ended with exit 3 (FG6024) and left no report"),
        "{text}"
    );
    assert_eq!(
        (&doc["exit_code"], &doc["code"]),
        (&3.into(), &"FG6024".into())
    );

    // A run can end even before it knows where its log would go.
    let out = sample.run(&["run", "no-such-target"]);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    let (_, doc) = newer(&sample, &older);
    assert_eq!(doc["exit_code"], 2, "{doc}");
}

#[test]
fn a_run_that_keeps_no_log_is_named_and_an_interrupted_one_shows_its_report() {
    let (sample, older) = green();
    let settings = sample.home.path().join("fastgate/fastgate.yaml");
    let usual = fs::read_to_string(&settings).unwrap();
    fs::write(&settings, format!("{usual}log: {{ enabled: false }}\n")).unwrap();
    let out = sample.run(&["run", "api.unit", "--no-cache"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let (text, doc) = newer(&sample, &older);
    assert!(text.contains("ended with exit 0"), "{text}");
    assert_eq!(doc["exit_code"], 0, "{doc}");

    fs::write(settings, usual).unwrap();
    running(&sample, WAITS);
    let ready = sample.dir.path().join(".git/ready");
    let out = interrupt_when_ready(sample.command().args(["run", "api.unit", "--json"]), &ready);
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    let (last, out) = sample.json(&["last"]);
    assert_eq!(code(&out), 0, "{last:#}");
    assert!(last["newer"].is_null(), "{last:#}");
    assert_eq!(last["last"]["report"]["exit_code"], 130);
}

#[test]
fn last_still_names_a_run_whose_start_a_power_cut_tore() {
    let (sample, older) = green();
    let (last, _) = sample.json(&["last"]);
    let report = std::path::PathBuf::from(last["last"]["report_path"].as_str().unwrap());
    let logs = report.ancestors().nth(2).unwrap();
    let outside = sample.dir.path().join("outside.log");
    sample.run(&["run", "api.unit", "--log", outside.to_str().unwrap()]);
    let start = fs::read_dir(logs)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_file())
        .unwrap();
    fs::write(&start, "").unwrap();
    let (text, doc) = newer(&sample, &older);
    assert!(text.contains("left no report"), "{text}");
    assert!(doc["command"].is_null(), "{doc}");
}
