//! When Go answers a package from its saved result, and what fastgate makes of the answer.

use super::{CONFIG, project, run};
use crate::common::{Sample, code, write};
use serde_json::{Value, json};

/// A package no other test has, so no other test saves its result first.
fn named(name: &str, body: &str) -> Sample {
    project(&format!(
        "package fixture\nimport (\"testing\"; \"time\")\nfunc Test{name}(t *testing.T) {{ {body} }}\nvar _ = time.Now\n"
    ))
}

fn passes(sample: &Sample, args: &[&str]) -> Value {
    let (doc, exit) = run(sample, sample.dir.path(), args, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    doc["targets"][0]["cached_by_go"].clone()
}

#[test]
fn an_unchanged_package_is_not_run_again_at_any_width() {
    let sample = named("Unchanged", "time.Sleep(20 * time.Millisecond)");
    let one = json!({"packages": 1, "cases": 1});
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_eq!(passes(&sample, &[]), one);
    let narrow = CONFIG.replace("parallel = true", "parallel = false");
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), narrow)
        .expect("another width");
    assert_eq!(passes(&sample, &[]), one);
    // Its time is of the first run, and the history holds it once.
    let (times, out) = sample.json(&["times", "go"]);
    assert_eq!(code(&out), 0, "{times}");
    assert_eq!(times["cases"][0]["runs"], 1, "{times}");
}

#[test]
fn a_run_that_reuses_nothing_and_a_rerun_of_one_case_are_real_runs() {
    let sample = named("Real", "");
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_eq!(passes(&sample, &["--no-cache"]), Value::Null);
    let one = ["--case", "example.test/fixture TestReal"];
    assert_eq!(passes(&sample, &one), Value::Null);
    assert_eq!(passes(&sample, &one), Value::Null);
    assert_ne!(passes(&sample, &[]), Value::Null);
}

#[test]
fn a_changed_package_runs_and_the_others_do_not() {
    let sample = named("Leaf", "");
    let dir = sample.dir.path();
    let other = "package other\nimport \"testing\"\nfunc TestOther(t *testing.T) {}\n";
    write(dir, "other/other_test.go", other);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    write(
        dir,
        "other/other_test.go",
        &other.replace("{}", "{ t.Fatal() }"),
    );
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 1, "{doc}");
}

/// The parts run in workers of their own, and the target's row counts what Go answered in each.
#[test]
fn a_split_target_counts_what_go_answered_in_its_parts() {
    let sample = named("Split", "");
    let split = "
[target.go]
runner = 'parts'
parts = ['leaf', 'peer']
[target.leaf]
runner = 'go'
selection = 'opt-in'
[target.leaf.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
[target.peer]
runner = 'command'
selection = 'opt-in'
command = ['true']
";
    let dir = sample.dir.path();
    crate::common::write_project(dir.join("fastgate.toml"), split).expect("a split target");
    let cached = || {
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["targets"][0]["parts"].as_array().unwrap().len(), 2);
        doc["targets"][0]["cached_by_go"].clone()
    };
    assert_eq!(cached(), Value::Null);
    assert_eq!(cached(), json!({"packages": 1, "cases": 1}));
}

#[test]
fn a_saved_time_over_the_budget_is_measured_again() {
    let sample = named("Slow", "time.Sleep(60 * time.Millisecond)");
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_ne!(passes(&sample, &[]), Value::Null);
    let tight = CONFIG.replace("parallel = true", "parallel = true\nbudget = '30ms'");
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), tight)
        .expect("a lower budget");
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_ne!(exit, 0, "{doc}");
    assert!(doc["targets"][0]["cached_by_go"].is_null(), "{doc}");
    assert!(
        doc["diagnostics"].to_string().contains("over their budget"),
        "{doc}"
    );
}

mod service;

#[test]
fn service_guard_keeps_ordinary_substring_results() {
    let sample = named("Selected", "");
    let args = ["--filter", "Select"];
    assert_eq!(passes(&sample, &args), Value::Null);
    assert_eq!(passes(&sample, &args), json!({"packages": 1, "cases": 1}));
}
