//! Each tracked test file is a separate command launch and case.

use crate::common::{LIGHT_JOBS, Sample, code, git, guard_off, stderr};
use serde_json::Value;
use std::fs;

const TARGET: &str = r#"
[target.t]
runner = "command"
parallel = true
per-file = { files = ["specs/*.spec"], command = ["/bin/sh", "run.sh", "{file}"] }
"#;

const SCRIPT: &str = r#"
read -r expected < "$1" || exit 2
name=${1##*/}
printf 'CUT4 launch %s\n' "$name"
case "$name" in
    a.spec | 'b spaced.spec') read -r shared < shared.txt && test "$shared" != fail || exit 2 ;;
esac
test "$expected" != fail
"#;

const JUNIT: &str = r#"
read -r expected < "$1" || exit 2
test "$expected" != missing || exit 0
failure=
if test "$expected" = fail; then
    failure='<failure message="a bad result from this file"/>'
fi
printf '<testsuite><testcase name="same" time="0.01">%s</testcase><testcase name="also same" time="0.01"/></testsuite>\n' "$failure" > "$FASTGATE_JUNIT"
test "$expected" != fail
"#;

fn fixture(config: &str, script: &str) -> Sample {
    let sample = Sample::in_target_dir();
    let root = sample.dir.path();
    fs::create_dir(root.join("specs")).unwrap();
    for name in ["a.spec", "b spaced.spec", "c.spec"] {
        fs::write(root.join("specs").join(name), "pass\n").unwrap();
    }
    fs::write(root.join("shared.txt"), "pass\n").unwrap();
    fs::write(root.join("run.sh"), script).unwrap();
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(
        root,
        &[
            "add",
            "fastgate.toml",
            ".fastgate",
            "run.sh",
            "shared.txt",
            "specs",
        ],
    );
    fs::write(root.join("specs/untracked.spec"), "fail\n").unwrap();
    sample
}

#[track_caller]
fn run(sample: &Sample, extra: &[&str], exit: i32) -> Value {
    let args = [&["run", "t"][..], extra].concat();
    invoke(sample, &args, exit)
}

#[track_caller]
fn invoke(sample: &Sample, args: &[&str], exit: i32) -> Value {
    invoke_with_path(sample, args, exit, "/usr/bin:/bin")
}

#[track_caller]
fn invoke_with_path(sample: &Sample, args: &[&str], exit: i32, path: &str) -> Value {
    let (doc, output) = sample.json_with_closed_inheritance(args, &[LIGHT_JOBS, ("PATH", path)]);
    assert_eq!(code(&output), exit, "{doc}\n{}", stderr(&output));
    doc
}

#[track_caller]
fn assert_launches(doc: &Value, expected: &[&str]) {
    let log = doc["targets"][0]["log"].as_str().expect("target log");
    let contents = fs::read_to_string(log).unwrap();
    let mut launched: Vec<_> = contents
        .lines()
        .filter_map(|line| line.strip_prefix("CUT4 launch "))
        .collect();
    launched.sort_unstable();
    assert_eq!(launched, expected, "{contents}");
}

#[test]
fn three_tracked_files_launch_once_each_and_filter_by_the_file_label() {
    let sample = fixture(TARGET, SCRIPT);
    let full = run(&sample, &[], 0);
    assert_eq!(full["cases"]["selected"], 3, "{full}");
    assert_eq!(full["cases"]["passed"], 3, "{full}");
    assert_launches(&full, &["a.spec", "b spaced.spec", "c.spec"]);

    let exact = run(&sample, &["--case", "specs/b spaced.spec"], 0);
    assert_eq!(exact["cases"]["selected"], 1, "{exact}");
    assert_eq!(exact["cases"]["passed"], 1, "{exact}");
    assert_launches(&exact, &["b spaced.spec"]);
}

#[test]
fn a_file_added_during_a_cold_run_invalidates_the_inventory() {
    if guard_off() {
        return;
    }
    let sample = fixture(
        TARGET,
        r#"
case "${1##*/}" in
    a.spec) /usr/bin/git add -- specs/untracked.spec || exit 2 ;;
esac
"#,
    );
    let report = run(&sample, &[], 3);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["cause"]
                    .as_str()
                    .is_some_and(|cause| cause.contains("inventory"))
            }),
        "{report}"
    );
}

#[test]
fn a_deleted_file_leaves_the_inventory_even_before_staging_the_deletion() {
    let sample = fixture(TARGET, SCRIPT);
    fs::remove_file(sample.dir.path().join("specs/b spaced.spec")).unwrap();
    let doc = run(&sample, &[], 0);
    assert_eq!(doc["cases"]["selected"], 2, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_launches(&doc, &["a.spec", "c.spec"]);
}

#[test]
fn the_per_file_command_requires_the_file_placeholder() {
    let sample = fixture(&TARGET.replace("{file}", "fixed.spec"), SCRIPT);
    let doc = run(&sample, &[], 2);
    assert!(
        doc["diagnostics"].as_array().unwrap().iter().any(|diag| {
            diag["cause"]
                .as_str()
                .is_some_and(|cause| cause.contains("{file}"))
        }),
        "{doc}"
    );
}

#[test]
fn per_file_junit_reports_preserve_file_grain_and_cannot_supply_a_peer_report() {
    let sample = fixture(&format!("{TARGET}junit = true\n"), JUNIT);
    let full = run(&sample, &[], 0);
    assert_eq!(full["cases"]["selected"], 3, "{full}");
    assert_eq!(full["cases"]["passed"], 3, "{full}");

    let path = sample.dir.path().join("specs/b spaced.spec");
    fs::write(&path, "fail\n").unwrap();
    let failure = run(&sample, &["--no-fail-fast"], 1);
    assert_eq!(failure["cases"]["failed"], 1, "{failure}");
    assert_eq!(failure["cases"]["passed"], 2, "{failure}");
    assert_eq!(
        failure["failures"][0]["case"], "specs/b spaced.spec",
        "{failure}"
    );

    fs::write(&path, "missing\n").unwrap();
    let missing = run(&sample, &["--no-fail-fast"], 3);
    assert_ne!(missing["targets"][0]["status"], "passed", "{missing}");
}

#[test]
fn a_valid_skipped_file_is_counted_beside_the_passing_files() {
    let sample = fixture(
        &format!("{TARGET}junit = true\n"),
        r#"
read -r expected < "$1" || exit 2
case "$expected" in
    skip) row='<testcase name="test"><skipped/></testcase>' ;;
    empty) row='' ;;
    *) row='<testcase name="test" time="0.01"/>' ;;
esac
printf '<testsuite>%s</testsuite>\n' "$row" > "$FASTGATE_JUNIT"
"#,
    );
    let root = sample.dir.path();
    let skipped = root.join("specs/a.spec");
    fs::write(&skipped, "skip\n").unwrap();
    let mixed = run(&sample, &[], 0);
    assert_eq!(mixed["cases"]["passed"], 2, "{mixed}");
    assert_eq!(mixed["cases"]["skipped"], 1, "{mixed}");

    for file in ["specs/b spaced.spec", "specs/c.spec"] {
        fs::write(root.join(file), "skip\n").unwrap();
    }
    let none = run(&sample, &[], 1);
    assert_eq!(none["targets"][0]["status"], "no_tests", "{none}");
    assert_eq!(none["cases"]["skipped"], 3, "{none}");

    fs::write(skipped, "empty\n").unwrap();
    let empty = run(&sample, &[], 3);
    assert_eq!(empty["cases"]["skipped"], 2, "{empty}");
}

#[test]
fn fail_fast_does_not_launch_the_files_after_a_verified_failure() {
    let sample = fixture(
        &TARGET.replace("parallel = true", "parallel = false"),
        SCRIPT,
    );
    fs::write(sample.dir.path().join("specs/a.spec"), "fail\n").unwrap();
    let stopped = run(&sample, &[], 1);
    assert_launches(&stopped, &["a.spec"]);
    assert_eq!(
        stopped["stopped"]["first_case"], "specs/a.spec",
        "{stopped}"
    );
    assert_eq!(
        stopped["stopped"]["not_run"],
        serde_json::json!(["specs/b spaced.spec", "specs/c.spec"]),
        "{stopped}",
    );
    let all = run(&sample, &["--no-fail-fast"], 1);
    assert_launches(&all, &["a.spec", "b spaced.spec", "c.spec"]);
    assert!(all["stopped"].is_null(), "{all}");
}
