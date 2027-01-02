//! Which copies outlive a finished check while a different borrower is still working.

use super::super::notes;
use super::*;
use crate::common::kinds::kind;

const STORAGE: &str = "\
services:
  storage:
    run: ['true']
    ready: ['true']
    cleanup: ['true']
    reads: []
";

#[test]
fn a_memory_retry_keeps_a_check_of_a_service_with_no_refresh_command() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project(TAKES);
    sample.write(".fastgate/resources/db.yaml", STORAGE);
    commit(sample.dir.path(), "one server with no copies");
    let (doc, exit) = beside(&sample);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    assert_reused(&kind(&doc, "tests"), &["api.early"]);
    assert_eq!(read(&sample, "early"), "yes\n", "{doc}");
}

#[test]
fn a_memory_retry_keeps_a_check_with_two_services_and_a_separate_copy_per_test() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = database();
    let file = ".fastgate/boundaries/api.yaml";
    sample.write("cases/long.txt", "long");
    let api = read(&sample, file)
        .replacen("resources: [db]", "resources: [db, files]", 1)
        .replace(
            "run: [python3, takes.py]",
            "run: [python3, takes.py, '{file}'], each: [cases/*.txt]",
        );
    sample.write(
        file,
        &api.replace(
            "resources: [db]",
            "resources: [db.postgres: { refresh: each-test }, files]",
        ),
    );
    sample.write(".fastgate/resources/files.yaml", STORAGE);
    commit(
        sample.dir.path(),
        "a shared server and a database copy per test",
    );
    super::check_database(&sample);
}

#[test]
fn a_run_stopped_for_memory_reuses_the_finished_borrower_in_its_repeat() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project(TAKES);
    let (doc, exit) = stop_beside(&sample, &["run", "api.early", "api.work"], || true);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    assert_reused(&doc, &["api.early"]);
    assert_eq!(read(&sample, "early"), "yes\n", "{doc}");
    assert_eq!(read(&sample, "tried").lines().count(), 2, "{doc}");
}

/// Runs `args` until the short check is done and `also` holds, and then lets the other one take its
/// memory.
fn stop_beside(
    sample: &Sample,
    args: &[&str],
    also: impl Fn() -> bool,
) -> (serde_json::Value, i32) {
    sample.write("held", "");
    let mut run = piped(sample.kept_command().args(args).arg("--json").envs([COLD]));
    until_beside(
        &mut run,
        "the short check handed its proof to the run",
        || handed_off(sample) && also(),
    );
    std::fs::remove_file(sample.dir.path().join("held")).unwrap();
    document(&run.wait_with_output().unwrap())
}

/// A test failed before the stop. A second try could hide that, so the run ends there and its report
/// still says what each check used.
#[test]
fn a_run_that_is_stopped_after_a_test_failed_is_not_repeated_and_keeps_the_peaks() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    // Give the sampler a working phase before the spike. An empty slice
    // followed immediately by a kill can disappear between readings.
    let sample = project(&TAKES.replace(
        "PARTS = 32",
        "data = bytearray(48 << 20)\nassert sum(data) == 0\nPARTS = 32",
    ));
    let file = ".fastgate/boundaries/api.yaml";
    let wrong = "  wrong: { type: test, run: ['false'], reads: [] }\n";
    sample.write(file, &(read(&sample, file) + wrong));
    commit(sample.dir.path(), "a check that fails");
    let args = [
        "run",
        "api.early",
        "api.work",
        "api.wrong",
        "--no-fail-fast",
    ];
    let (doc, exit) = stop_beside(&sample, &args, || !notes(&sample).is_empty());
    assert_eq!(exit, 3, "{doc}");
    assert!(said(&doc, "FG8038").is_empty(), "{doc}");
    assert_eq!(read(&sample, "tried").lines().count(), 1, "{doc}");
    assert!(notes(&sample).is_empty(), "{doc}");
    let stop = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG8024")
        .expect("memory stop");
    for target in ["api.early", "api.work"] {
        let prefix = format!("check {target} peak ");
        let notes = stop["notes"].as_array().unwrap();
        assert!(
            notes
                .iter()
                .filter_map(|note| note.as_str()?.strip_prefix(&prefix))
                .any(|value| value
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<f64>().ok())
                    .is_some_and(|n| n > 0.0)),
            "{stop}"
        );
    }
}
