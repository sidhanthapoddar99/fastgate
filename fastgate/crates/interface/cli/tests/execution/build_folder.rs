//! Commands that build in one folder with CMake or Ninja take turns, because neither tool keeps a
//! second build out of its folder. Commands with a folder each run side by side.

use crate::common::{self, FIXED_QUEUE, Sample};
use serde_json::Value;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt as _;

/// Stands in for both tools, and fails when another build is in its folder.
const ALONE: &str = "#!/bin/sh\nmkdir \"$2/busy\" || exit 1\nsleep 0.2\n\
    echo \"$FASTGATE_LEASE_THREADS\" >> \"$2/widths\"\nrmdir \"$2/busy\"\n";
/// Ends once a build runs in each of the folders `a` and `b`.
const TOGETHER: &str =
    "#!/bin/sh\ntouch \"$2/here\"\nuntil [ -e a/here ] && [ -e b/here ]; do sleep 0.02; done\n";
/// Ends once the run is charged for one thread and no more.
const NARROW: &str = "until grep -q '\"remaining_threads\":1[,}]' \"$FASTGATE_RUNTIME/$FASTGATE_LEASE.run\"; \
    do sleep 0.02; done";

/// Runs targets of these names and shell lines on eight threads, and gives the folder and report.
fn run(tool: &str, parallel: bool, targets: &[(&str, &str)]) -> (Sample, Value) {
    let s = crate::queue::sample();
    for name in ["bin/cmake", "bin/ninja", "bin/ctest"] {
        s.write(name, tool);
        fs::set_permissions(s.dir.path().join(name), Permissions::from_mode(0o755))
            .expect("a mode");
    }
    for folder in ["a", "b", "build"] {
        fs::create_dir(s.dir.path().join(folder)).expect("a build folder");
    }
    std::os::unix::fs::symlink("build", s.dir.path().join("link")).expect("a link");
    fs::create_dir_all(s.runtime().join("fastgate")).expect("a runtime folder");
    let queue = fastgate_queue::Store::at(&s.runtime().join("fastgate/queue")).expect("a queue");
    let leases = queue.root().join("leases");
    let target = |(name, line): &(&str, &str)| {
        let line = line.replace("$FASTGATE_RUNTIME", leases.to_str().expect("a UTF-8 path"));
        let run = serde_json::json!(["sh", "-c", line.replace('}', "}}")]);
        format!(
            "  {name}: {{ type: test, run: {run}, reads: [], limit: 30s, parallel: {parallel} }}\n"
        )
    };
    let targets: String = targets.iter().map(target).collect();
    let api = format!("paths: ['**']\ncustom:\n{targets}");
    s.config(&[("boundaries/api.yaml", &api)]);
    s.machine("cpu=8");
    let mut run = s.kept_command();
    run.args(["run", "--only", "tests", "--no-cache", "--json"])
        .envs([FIXED_QUEUE]);
    let (doc, exit) = common::document(&run.output().expect("a run"));
    assert_eq!(exit, 0, "{doc}");
    common::conforms(&s, &["run"], &doc);
    (s, doc)
}

/// What each target waited for in the run before it started, in the order of the words.
fn reasons(doc: &Value) -> Vec<&str> {
    let targets = doc["targets"].as_array().expect("targets");
    let words = targets.iter().map(|target| &target["in_run_queue_reason"]);
    let mut words: Vec<_> = words.map(|word| word.as_str().expect("a reason")).collect();
    words.sort_unstable();
    words
}

#[test]
fn commands_that_build_in_one_folder_take_turns_with_all_threads() {
    let lines = [
        ("one", "bin/cmake --build build"),
        ("two", "cd build && ../bin/ninja -C ../build"),
        ("three", "bin/ninja -C link unit"),
    ];
    let (s, doc) = run(ALONE, true, &lines);
    let widths = fs::read_to_string(s.dir.path().join("build/widths")).expect("widths");
    assert_eq!(widths, "8\n8\n8\n");
    assert_eq!(reasons(&doc), ["builds", "builds", "setup"], "{doc}");
    let log = fs::read_to_string(doc["log"]["path"].as_str().expect("a log")).expect("a log");
    let told = log.contains("longest in-run queue") && log.contains(" for another build)");
    assert!(told, "{log}");
}

#[test]
fn ctest_waits_for_a_build_in_its_test_directory() {
    let lines = [
        ("compile", "bin/cmake --build build"),
        ("tests", "bin/ctest --test-dir link"),
    ];
    let (_, doc) = run(ALONE, true, &lines);
    assert_eq!(reasons(&doc), ["builds", "setup"], "{doc}");
}

#[test]
fn two_ctest_readers_can_start_together() {
    let tool =
        "#!/bin/sh\ntouch \"$2/$3\"\nuntil [ -e build/a ] && [ -e build/b ]; do sleep 0.02; done\n";
    let lines = [
        ("one", "bin/ctest --test-dir build a"),
        ("two", "bin/ctest --test-dir build b"),
    ];
    let (_, doc) = run(tool, true, &lines);
    assert_eq!(reasons(&doc), ["setup", "setup"], "{doc}");
}

#[test]
fn commands_that_build_in_a_folder_each_run_side_by_side() {
    let lines = [("one", "bin/ninja -C a"), ("two", "bin/ninja -C b")];
    let (_, doc) = run(TOGETHER, true, &lines);
    assert_eq!(reasons(&doc), ["setup", "setup"], "{doc}");
}

/// Of commands with one thread each only one runs at a time, so the run keeps one thread for them.
#[test]
fn a_run_holds_no_threads_for_commands_that_wait_for_their_turn() {
    let line = format!("bin/ninja -C build && {NARROW}");
    let lines = ["one", "two", "three"].map(|name| (name, line.as_str()));
    run(ALONE, false, &lines);
}
