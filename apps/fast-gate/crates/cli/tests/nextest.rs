//! The nextest runner end to end on a workspace whose test programs collide: every case keeps its
//! own identity, a second run with slow-first priorities still runs, a failure lands on the case
//! that failed, and budgets fail a slow case.

mod common;

use common::fixture::{self, CASES};
use common::{code, stdout};
use serde_json::Value;

fn json(out: &std::process::Output) -> Value {
    serde_json::from_str(&stdout(out)).unwrap_or_else(|e| panic!("{e}: {}", stdout(out)))
}

/// The case IDs the history holds for the newest run, with their statuses, read through `times`.
fn judged(dir: &std::path::Path, home: &std::path::Path) -> Vec<(String, String)> {
    let out = fixture::run(
        dir,
        home,
        &["times", "all", "--slowest", "100", "--json"],
        &[],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc = json(&out);
    let mut all: Vec<(String, String)> = doc["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("cases: {doc}"))
        .iter()
        .map(|c| {
            let s = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
            (s("case_id"), s("last_status"))
        })
        .collect();
    all.sort();
    all
}

#[test]
fn every_case_keeps_its_own_binary_and_a_second_run_with_priorities_passes() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    for run in ["first", "second, with priorities from the first"] {
        let out = fixture::run(&dir, home.path(), &["run", "all", "--json"], &[]);
        assert_eq!(
            code(&out),
            0,
            "{run}: {}\n{}",
            stdout(&out),
            common::stderr(&out)
        );
        let ids: Vec<String> = judged(&dir, home.path())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut want: Vec<String> = CASES.iter().map(|c| (*c).to_owned()).collect();
        want.sort();
        assert_eq!(ids, want, "{run}");
    }
}

#[test]
fn a_failure_in_one_of_three_programs_named_foo_lands_on_that_program() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    for (which, case) in [
        ("bin", "foo::bin/foo tests::works"),
        ("test", "foo::foo works"),
        ("lib", "foo tests::works"),
        ("x,y", "foo::odd x,y"),
    ] {
        let out = fixture::run(
            &dir,
            home.path(),
            &["run", "all", "--json"],
            &[("FIXTURE_FAIL", which)],
        );
        assert_eq!(code(&out), 1, "{which}: {}", stdout(&out));
        let failed: Vec<String> = judged(&dir, home.path())
            .into_iter()
            .filter(|(_, s)| s != "passed")
            .map(|(id, _)| id)
            .collect();
        assert_eq!(failed, [case], "{which}");
    }
}

#[test]
fn a_case_over_its_budget_fails_and_one_past_its_cap_is_stopped() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--budget", "300ms", "--json"],
        &[("FIXTURE_SLOW_MS", "500")],
    );
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let slow = judged(&dir, home.path())
        .into_iter()
        .find(|(id, _)| id == "foo tests::slow");
    assert_eq!(slow.map(|(_, s)| s).as_deref(), Some("failed"));

    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--budget", "200ms", "--json"],
        &[("FIXTURE_SLOW_MS", "60000")],
    );
    assert_eq!(
        code(&out),
        1,
        "a case stopped at three budgets fails: {}",
        stdout(&out)
    );
    let doc = json(&out);
    let failure = doc["failures"]
        .as_array()
        .and_then(|f| f.iter().find(|f| f["case"] == "foo tests::slow"))
        .cloned();
    assert_eq!(
        failure.map(|f| f["why"].clone()),
        Some(Value::from("timed_out")),
        "{doc}"
    );
}
