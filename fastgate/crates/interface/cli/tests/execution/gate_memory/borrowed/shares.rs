//! Which copies outlive a finished check while a different borrower is still working.

use super::*;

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
    assert_reused(&doc["rungs"][2]["details"], &["api.early"]);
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
fn the_run_after_a_memory_stop_reuses_the_finished_borrower() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    // Only the first attempt spikes. A plain run gets no automatic gate retry.
    let sample = project(&TAKES.replace("PARTS = 32", "if not once: asked = 1\nPARTS = 32"));
    let doc = stop_beside(&sample);
    assert!(!said(&doc, "FG8024").is_empty(), "{doc}");
    let retry = sample
        .kept_command()
        .args(BOTH)
        .envs([COLD])
        .output()
        .unwrap();
    let (doc, exit) = document(&retry);
    assert_eq!(exit, 0, "{doc}");
    assert_reused(&doc, &["api.early"]);
    assert_eq!(read(&sample, "early"), "yes\n", "{doc}");
    assert_eq!(read(&sample, "tried").lines().count(), 2, "{doc}");
}

const BOTH: [&str; 4] = ["run", "api.early", "api.work", "--json"];

fn stop_beside(sample: &Sample) -> serde_json::Value {
    sample.write("held", "");
    let mut run = piped(sample.kept_command().args(BOTH).envs([COLD]));
    until_beside(
        &mut run,
        "the short check handed its proof to the run",
        || handed_off(sample),
    );
    std::fs::remove_file(sample.dir.path().join("held")).unwrap();
    let (doc, exit) = document(&run.wait_with_output().unwrap());
    assert_eq!(exit, 3, "{doc}");
    doc
}

#[test]
fn a_stopped_parallel_run_retains_both_check_peaks() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    // Give the sampler a working phase before the spike. An empty slice
    // followed immediately by a kill can disappear between readings.
    let sample = project(&TAKES.replace(
        "PARTS = 32",
        "data = bytearray(48 << 20)\nassert sum(data) == 0\nPARTS = 32",
    ));
    let doc = stop_beside(&sample);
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
