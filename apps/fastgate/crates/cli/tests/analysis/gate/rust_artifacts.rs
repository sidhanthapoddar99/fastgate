//! Real Rust landing credit across distinct Cargo test binaries.

mod fixture;

use crate::common;
use fixture::{CLI_FAILURE, CLI_V2, DSO_CASE, LEAF_CASES, Workspace};
use serde_json::Value;
use std::fs;
use std::path::Path;

#[test]
fn a_clean_landing_credits_the_unchanged_binary_after_a_cli_only_edit() {
    if common::guard_off() {
        return;
    }
    let workspace = Workspace::new(LEAF_CASES);
    let seed = workspace.gate(true, 0);
    assert_eq!(test_target(&seed)["cases"]["passed"], 5, "{seed}");
    no_cargo_trace(&seed);
    workspace.gate(true, 0);
    assert_credited(&workspace.gate(true, 0));

    workspace.put("cli/src/main.rs", CLI_V2);
    workspace.commit("Change the CLI executable");
    let reused = workspace.gate(true, 0);
    let target = test_target(&reused);
    let rows = actual_rows(target);
    assert!(ran(&rows, "cli_runs"), "{rows:?}\n{reused}");
    let leaf_runs = rows
        .iter()
        .filter(|id| case_name(id).starts_with("leaf_"))
        .count();
    let hedged = target["case_reuse"]["hedged"].as_u64().unwrap_or(0);
    assert!(leaf_runs <= 2, "{rows:?}\n{reused}");
    assert!((1..=2).contains(&hedged), "{reused}");
    assert_eq!(target["case_reuse"]["ran"], 1 + leaf_runs, "{reused}");
    assert_eq!(target["case_reuse"]["credited"], 4 - leaf_runs, "{reused}");
    no_cargo_trace(&reused);

    let ordinary = workspace.gate(false, 0);
    assert_eq!(test_target(&ordinary)["cases"], target["cases"]);
    assert_eq!(actual_rows(test_target(&ordinary)).len(), 5, "{ordinary}");

    workspace.put("cli/src/main.rs", CLI_FAILURE);
    workspace.commit("Make the rebuilt CLI fail");
    assert_current_failure(&workspace, "cli_runs");
}

#[test]
fn a_changed_library_reruns_its_case_and_a_wrapped_inventory_earns_no_credit() {
    if common::guard_off() {
        return;
    }
    let workspace = Workspace::new(&format!("{LEAF_CASES}\n{DSO_CASE}"));
    workspace.library_fixture();
    workspace.commit("Add the runtime library fixture");
    let seed = workspace.gate(true, 0);
    assert_eq!(test_target(&seed)["cases"]["passed"], 6, "{seed}");
    no_cargo_trace(&seed);
    workspace.gate(true, 0);
    let replay = workspace.gate(true, 0);
    assert!(
        test_target(&replay)["case_reuse"]["credited"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{replay}"
    );

    workspace.library(1);
    workspace.commit("Change only the loaded library");
    assert_current_failure(&workspace, "leaf_loads_library");

    workspace.library(0);
    let marker = workspace.wrap_discovery();
    workspace.commit("Use a wrapper for discovery");
    let mut listed = 0;
    for reuse in [true, true, false] {
        let report = workspace.gate(reuse, 0);
        let target = test_target(&report);
        assert!(target["case_reuse"].is_null(), "{report}");
        assert_eq!(actual_rows(target).len(), 6, "{report}");
        let next = fs::read_to_string(&marker).unwrap().lines().count();
        assert!(next > listed, "the wrapper did not list the tests");
        listed = next;
    }
}

#[test]
fn cargo_regenerating_a_case_input_does_not_quarantine_the_old_pass() {
    if common::guard_off() {
        return;
    }
    let cases = LEAF_CASES.replace("assert_eq!(", "check_generated(); assert_eq!(");
    let workspace = Workspace::new(&format!("{cases}\n{CHECK_GENERATED}"));
    workspace.put("leaf/build.rs", GENERATED_BUILD);
    workspace.put("leaf/value", "good");
    workspace.commit("Set up a generated test input");
    workspace.gate(true, 0);
    workspace.gate(true, 0);
    assert_credited(&workspace.gate(true, 0));

    workspace.put("leaf/value", "bad");
    workspace.commit("Regenerate the fixture with a failing value");
    for reuse in [true, false] {
        let report = workspace.gate(reuse, 1);
        assert_eq!(test_target(&report)["cases"]["failed"], 4, "{report}");
        assert!(!report.to_string().contains("FG6017"), "{report}");
    }
}

#[test]
fn tightening_a_case_timeout_requires_a_current_verdict() {
    if common::guard_off() {
        return;
    }
    let workspace = Workspace::new(&format!("{LEAF_CASES}\n{SLOW_LEAF_CASE}"));
    workspace.gate(true, 0);
    workspace.gate(true, 0);
    assert_credited(&workspace.gate(true, 0));

    workspace.put(
        ".config/nextest.toml",
        r#"[[profile.default.overrides]]
filter = 'test(=leaf_slow)'
slow-timeout = { period = "25ms", terminate-after = 1, grace-period = "0ms" }
"#,
    );
    workspace.commit("Tighten the slow case timeout");
    for reuse in [true, false] {
        let report = workspace.gate(reuse, 1);
        assert!(
            ran(&actual_rows(test_target(&report)), "leaf_slow"),
            "{report}"
        );
        assert!(!report.to_string().contains("FG6017"), "{report}");
    }
}

#[test]
fn a_current_rust_hedge_disagreement_refuses_its_saved_recipe() {
    if common::guard_off() {
        return;
    }
    let cases = LEAF_CASES.replace("assert_eq!(", "requires_multiple_threads(); assert_eq!(");
    let workspace = Workspace::new(&format!("{cases}\n{SCHEDULING_DEPENDENT}"));
    workspace.put(
        "cli/tests/proof.rs",
        &format!(
            "#[test] fn cli_runs() {{ requires_multiple_threads(); }}\n{SCHEDULING_DEPENDENT}"
        ),
    );
    workspace.commit("Exercise the hedge on an unkeyed scheduling fact");
    workspace.gate_at(true, 0, "4");
    workspace.gate_at(true, 0, "4");
    assert_credited(&workspace.gate_at(true, 0, "4"));

    let disagreed = workspace.gate_at(true, 1, "1");
    assert!(disagreed.to_string().contains("FG6017"), "{disagreed}");
    let refused = workspace.gate_at(true, 1, "1");
    assert!(!refused.to_string().contains("FG6017"), "{refused}");
    assert_eq!(test_target(&refused)["cases"]["failed"], 5, "{refused}");
}

const SCHEDULING_DEPENDENT: &str = r#"
fn requires_multiple_threads() {
    let threads = std::env::var("NEXTEST_TEST_THREADS").unwrap();
    assert!(threads.parse::<usize>().unwrap() > 1);
}
"#;

fn assert_credited(report: &Value) {
    assert!(
        test_target(report)["case_reuse"]["credited"]
            .as_u64()
            .is_some_and(|count| count > 0),
        "{report}\n{}",
        fs::read_to_string(test_target(report)["log"].as_str().unwrap()).unwrap()
    );
}

const GENERATED_BUILD: &str = r#"
fn main() {
    println!("cargo::rerun-if-changed=value");
    std::fs::copy("value", "../target/leaf-input").unwrap();
}
"#;

const CHECK_GENERATED: &str = r#"
fn check_generated() {
    let input = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/leaf-input");
    assert_eq!(std::fs::read_to_string(input).unwrap(), "good");
}
"#;

const SLOW_LEAF_CASE: &str = r#"
#[test]
fn leaf_slow() {
    std::thread::sleep(std::time::Duration::from_millis(250));
}
"#;

fn assert_current_failure(workspace: &Workspace, name: &str) {
    for reuse in [true, false] {
        let report = workspace.gate(reuse, 1);
        let target = test_target(&report);
        let rows = junit(target);
        assert!(
            rows.iter().any(|row| {
                row["reported"] == "failed"
                    && row["id"].as_str().is_some_and(|id| case_name(id) == name)
            }),
            "{rows:?}\n{report}"
        );
        assert_eq!(target["status"], "failed", "{report}");
        assert_eq!(target["cases"]["failed"], 1, "{report}");
        assert!(!report.to_string().contains("FG6017"), "{report}");
    }
}

fn test_target(report: &Value) -> &Value {
    let targets = report["rungs"][2]["details"]["targets"]
        .as_array()
        .unwrap_or_else(|| panic!("no test results: {report}"));
    targets
        .iter()
        .find(|target| target["name"] == "rust")
        .unwrap_or_else(|| panic!("no Rust target: {report}"))
}

fn actual_rows(target: &Value) -> Vec<String> {
    junit(target)
        .iter()
        .filter(|row| row["reported"] != "skipped")
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

fn junit(target: &Value) -> Vec<Value> {
    let log = Path::new(target["log"].as_str().unwrap());
    let path = log.with_extension("").join("fork.junit.json");
    let bytes = fs::read(&path).unwrap_or_else(|why| {
        panic!(
            "{}: {why}\n{}",
            path.display(),
            fs::read_to_string(log).unwrap()
        )
    });
    serde_json::from_slice(&bytes).unwrap()
}

fn ran(rows: &[String], name: &str) -> bool {
    rows.iter().any(|case| case_name(case) == name)
}

fn case_name(id: &str) -> &str {
    id.rsplit_once(' ').map_or(id, |(_, name)| name)
}

fn no_cargo_trace(report: &Value) {
    let target = test_target(report);
    let log = fs::read_to_string(target["log"].as_str().unwrap()).unwrap();
    assert!(!log.contains("Rust trace cargo-producer"), "{log}");
}
