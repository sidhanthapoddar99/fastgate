//! Each tracked test file is a separate command launch and a separate reusable case.

use crate::common::{
    LIGHT_JOBS, Sample, code, git, guard_off, stderr,
    warm::{settle_inputs, until_hit},
};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const TARGET: &str = r#"
[target.t]
runner = "command"
threads = 2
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

const MUTATING_SCRIPT: &str = r#"
read -r action < "$1" || exit 2
case "${1##*/}" in
    c.spec)
        if test "$action" = mutate; then
            printf 'fail\n' > shared.txt
        fi ;;
    *) read -r shared < shared.txt && test "$shared" != fail ;;
esac
"#;

fn fixture(config: &str, script: &str) -> Sample {
    let sample = Sample::in_target_dir();
    let root = sample.dir.path();
    let global = sample.home.path().join("fastgate/fastgate.toml");
    let prior = fs::read_to_string(&global).unwrap();
    fs::write(global, format!("{prior}\n[cache]\ntree = 'on'\n")).unwrap();
    fs::create_dir(root.join("specs")).unwrap();
    for name in ["a.spec", "b spaced.spec", "c.spec"] {
        fs::write(root.join("specs").join(name), "pass\n").unwrap();
    }
    fs::write(root.join("shared.txt"), "pass\n").unwrap();
    fs::write(root.join("run.sh"), script).unwrap();
    fs::write(root.join("fastgate.toml"), config).unwrap();
    git(
        root,
        &["add", "fastgate.toml", "run.sh", "shared.txt", "specs"],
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
    let (doc, output) = sample.json_with_closed_inheritance(
        args,
        &[
            LIGHT_JOBS,
            ("PATH", path),
            ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ],
    );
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

fn warm(sample: &Sample) -> Value {
    until_hit(
        sample,
        &[],
        || run(sample, &[], 0),
        |doc| doc["cache"][0]["decision"] == "hit",
    )
}

#[test]
fn three_tracked_files_launch_once_each_and_filter_by_the_file_label() {
    let sample = fixture(TARGET, SCRIPT);
    let full = run(&sample, &["--no-cache"], 0);
    assert_eq!(full["cases"]["selected"], 3, "{full}");
    assert_eq!(full["cases"]["passed"], 3, "{full}");
    assert_launches(&full, &["a.spec", "b spaced.spec", "c.spec"]);

    let exact = run(&sample, &["--case", "specs/b spaced.spec"], 0);
    assert_eq!(exact["cases"]["selected"], 1, "{exact}");
    assert_eq!(exact["cases"]["passed"], 1, "{exact}");
    assert_launches(&exact, &["b spaced.spec"]);
}

#[test]
fn an_unchanged_inventory_hits_without_a_grant_and_edits_run_only_their_readers() {
    if guard_off() {
        return;
    }
    let sample = fixture(TARGET, SCRIPT);
    assert_eq!(warm(&sample)["width"], 0);

    let root = sample.dir.path();
    fs::write(root.join("specs/c.spec"), "pass-b\n").unwrap();
    settle_inputs(&sample, &[]);
    let one = run(&sample, &[], 0);
    assert_eq!(one["cases"]["passed"], 3, "{one}");
    assert_launches(&one, &["c.spec"]);

    // Keep this check independent of how many runs the changed case needs to earn its pass.
    assert_eq!(warm(&sample)["width"], 0);
    fs::write(root.join("shared.txt"), "pass-b\n").unwrap();
    settle_inputs(&sample, &[]);
    let shared = run(&sample, &[], 0);
    assert_eq!(shared["cases"]["passed"], 3, "{shared}");
    assert_launches(&shared, &["a.spec", "b spaced.spec"]);
}

#[test]
fn a_fresh_file_cannot_credit_cached_readers_after_mutating_their_input() {
    if guard_off() {
        return;
    }
    let sample = fixture(TARGET, MUTATING_SCRIPT);
    assert_eq!(warm(&sample)["width"], 0);

    let root = sample.dir.path();
    fs::write(root.join("specs/c.spec"), "mutate\n").unwrap();
    settle_inputs(&sample, &[]);
    let report = run(&sample, &[], 3);
    assert_eq!(
        fs::read_to_string(root.join("shared.txt")).unwrap(),
        "fail\n"
    );
    assert_eq!(report["ok"], false, "{report}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["cause"].as_str().is_some_and(|cause| {
                    cause.contains("changed")
                        && ["credit", "cache", "reuse", "pass"]
                            .into_iter()
                            .any(|word| cause.contains(word))
                })
            }),
        "{report}"
    );
    fs::write(root.join("shared.txt"), "pass\n").unwrap();
    fs::write(root.join("specs/c.spec"), "pass\n").unwrap();
    settle_inputs(&sample, &[]);
    assert_eq!(warm(&sample)["width"], 0);
}

#[test]
fn a_file_added_during_all_hit_lookup_cannot_be_omitted() {
    if guard_off() {
        return;
    }
    let sample = fixture(TARGET, SCRIPT);
    let root = sample.dir.path();
    let bin = root.join(".git/bin");
    fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        r#"#!/bin/sh
if test "$3" = ls-files && test "$4" = -z && test -f "$2/.git/stage-file"; then
    /usr/bin/git "$@" || exit
    /usr/bin/rm "$2/.git/stage-file" || exit
    exec /usr/bin/git -C "$2" add -- specs/untracked.spec
fi
exec /usr/bin/git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let args = ["run", "t"];
    until_hit(
        &sample,
        &[],
        || invoke_with_path(&sample, &args, 0, &path),
        |doc| doc["cache"][0]["decision"] == "hit",
    );
    fs::write(root.join(".git/stage-file"), "").unwrap();
    let report = invoke_with_path(&sample, &args, 1, &path);
    assert!(!root.join(".git/stage-file").exists());
    assert_eq!(
        report["failures"][0]["case"], "specs/untracked.spec",
        "{report}"
    );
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
    let doc = run(&sample, &["--no-cache"], 0);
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
    let full = run(&sample, &["--no-cache"], 0);
    assert_eq!(full["cases"]["selected"], 3, "{full}");
    assert_eq!(full["cases"]["passed"], 3, "{full}");

    let path = sample.dir.path().join("specs/b spaced.spec");
    fs::write(&path, "fail\n").unwrap();
    let failure = run(&sample, &["--no-cache", "--no-fail-fast"], 1);
    assert_eq!(failure["cases"]["failed"], 1, "{failure}");
    assert_eq!(failure["cases"]["passed"], 2, "{failure}");
    assert_eq!(
        failure["failures"][0]["case"], "specs/b spaced.spec",
        "{failure}"
    );

    fs::write(&path, "missing\n").unwrap();
    let missing = run(&sample, &["--no-cache", "--no-fail-fast"], 3);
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
    let mixed = run(&sample, &["--no-cache"], 0);
    assert_eq!(mixed["cases"]["passed"], 2, "{mixed}");
    assert_eq!(mixed["cases"]["skipped"], 1, "{mixed}");

    for file in ["specs/b spaced.spec", "specs/c.spec"] {
        fs::write(root.join(file), "skip\n").unwrap();
    }
    let none = run(&sample, &["--no-cache"], 1);
    assert_eq!(none["targets"][0]["status"], "no_tests", "{none}");
    assert_eq!(none["cases"]["skipped"], 3, "{none}");

    fs::write(skipped, "empty\n").unwrap();
    let empty = run(&sample, &["--no-cache"], 3);
    assert_eq!(empty["cases"]["skipped"], 2, "{empty}");
}

#[test]
fn fail_fast_does_not_launch_the_files_after_a_verified_failure() {
    let sample = fixture(&TARGET.replace("threads = 2", "threads = 1"), SCRIPT);
    fs::write(sample.dir.path().join("specs/a.spec"), "fail\n").unwrap();
    let stopped = run(&sample, &["--no-cache"], 1);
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
    let all = run(&sample, &["--no-cache", "--no-fail-fast"], 1);
    assert_launches(&all, &["a.spec", "b spaced.spec", "c.spec"]);
    assert!(all["stopped"].is_null(), "{all}");
}
