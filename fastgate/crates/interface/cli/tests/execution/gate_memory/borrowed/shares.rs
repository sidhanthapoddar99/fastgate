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
    sample.write("held", "");
    let args = ["run", "api.early", "api.work", "--json"];
    let mut run = piped(sample.kept_command().args(args).envs([COLD]));
    until_beside(
        &mut run,
        "the short check handed its proof to the run",
        || handed_off(&sample),
    );
    std::fs::remove_file(sample.dir.path().join("held")).unwrap();
    let (doc, exit) = document(&run.wait_with_output().unwrap());
    assert_eq!(exit, 3, "{doc}");
    assert!(!said(&doc, "FG8024").is_empty(), "{doc}");
    let retry = sample
        .kept_command()
        .args(args)
        .envs([COLD])
        .output()
        .unwrap();
    let (doc, exit) = document(&retry);
    assert_eq!(exit, 0, "{doc}");
    assert_reused(&doc, &["api.early"]);
    assert_eq!(read(&sample, "early"), "yes\n", "{doc}");
    assert_eq!(read(&sample, "tried").lines().count(), 2, "{doc}");
}
