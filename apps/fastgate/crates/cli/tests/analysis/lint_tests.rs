//! `fastgate lint-tests` on a sample project: what it reads, the exit it claims, and its SARIF.

use crate::common;
use crate::common::{Sample, code, git};
use std::fs;

const LONG_TEST: &str = "def test_a():\n    x = 1\n";

fn sample() -> Sample {
    let s = Sample::new();
    let dir = s.dir.path();
    fs::create_dir_all(dir.join("tests")).expect("tests");
    fs::write(dir.join("tests/test_a.py"), LONG_TEST).expect("a");
    fs::write(dir.join("tests/test_gone.py"), LONG_TEST).expect("gone");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "tests"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    s
}

#[test]
fn a_deleted_test_file_is_a_change_but_not_a_file_to_read() {
    let s = sample();
    fs::remove_file(s.dir.path().join("tests/test_gone.py")).expect("delete");
    let (doc, out) = s.json(&["lint-tests", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let text = doc.to_string();
    assert!(!text.contains("FG9010"), "{doc:#}");
    let (doc, out) = s.json(&["lint-tests"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert!(!doc.to_string().contains("FG9010"), "{doc:#}");
}

#[test]
fn a_test_file_that_cannot_be_read_is_not_a_pass() {
    let s = sample();
    fs::write(
        s.dir.path().join("tests/test_a.py"),
        b"def test_a():\n    x = '\xff'\n",
    )
    .expect("bytes");
    let out = s.run(&["lint-tests"]);
    assert_eq!(code(&out), 3);
}

#[test]
fn problems_come_in_path_order_whatever_the_threads() {
    let s = sample();
    for i in 0..40 {
        let path = s.dir.path().join(format!("tests/test_b{i:02}.py"));
        fs::write(path, "def test_x(:\n").expect("broken");
    }
    let (doc, _) = s.json(&["lint-tests", "--threads", "8"]);
    let places: Vec<String> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|d| d["location"]["file"].as_str().map(str::to_owned))
        .collect();
    let mut sorted = places.clone();
    sorted.sort();
    assert!(places.len() >= 40, "{doc:#}");
    assert_eq!(places, sorted);
}

#[test]
fn a_sarif_log_marks_a_run_that_could_not_finish() {
    let s = sample();
    fs::write(s.dir.path().join("tests/test_a.py"), b"\xff\xfe").expect("bytes");
    let (doc, out) = s.json(&["lint-tests", "--sarif"]);
    assert_eq!(code(&out), 3);
    let file = doc["sarif"].as_str().expect("report path");
    let log: serde_json::Value =
        serde_json::from_slice(&fs::read(file).expect("sarif")).expect("json");
    assert_eq!(
        log["runs"][0]["invocations"][0]["executionSuccessful"], false,
        "{log:#}"
    );
    assert_eq!(
        log["runs"][0]["tool"]["driver"]["version"],
        crate::common::product_version(),
        "the driver names the program's version, not a library crate's: {log:#}"
    );
}

#[test]
fn a_metadata_error_is_not_treated_as_a_deleted_test() {
    let s = sample();
    let tests = s.dir.path().join("tests");
    fs::remove_dir_all(&tests).expect("replace the temporary tests directory");
    fs::write(&tests, "a file blocks access to the tracked test names").expect("replacement");
    let (doc, out) = s.json(&["lint-tests"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(
        doc.to_string().contains("could not be inspected"),
        "{doc:#}"
    );
}

#[test]
fn a_deleted_looking_test_with_a_linked_parent_is_refused() {
    let s = sample();
    let tests = s.dir.path().join("tests");
    fs::remove_dir_all(&tests).expect("replace the temporary tests directory");
    std::os::unix::fs::symlink("missing-folder", tests).expect("broken link");
    let (doc, out) = s.json(&["lint-tests"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(doc.to_string().contains("not a plain directory"), "{doc:#}");
}

#[test]
fn lint_tests_reports_length_warnings_through_the_command() {
    let s = sample();
    let path = s.dir.path().join("tests/test_a.py");
    fs::write(
        path,
        format!("def test_long():\n{}", "    step()\n".repeat(41)),
    )
    .expect("test");
    let (doc, out) = s.json(&["lint-tests", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let unit = &doc["units"][0];
    assert_eq!(unit["status"], "passed", "{doc:#}");
    assert_eq!(unit["findings"][0]["rule"], "test-length", "{doc:#}");
    assert_eq!(unit["findings"][0]["level"], "warning", "{doc:#}");
}

#[test]
fn sarif_is_a_new_run_artifact_and_its_path_is_reported() {
    let s = sample();
    let args = ["lint-tests", "--sarif"];
    let (doc, output) = s.json(&args);
    assert_eq!(code(&output), 0);
    let first = std::path::Path::new(doc["sarif"].as_str().expect("report path"));
    assert!(first.starts_with(s.home.path().join("fastgate/runs")));
    let bytes = fs::read(first).expect("report contents");
    let output = s.run(&args);
    assert_eq!(code(&output), 0);
    let text = common::stdout(&output);
    let second = text
        .lines()
        .find_map(|line| line.strip_prefix("SARIF report: "))
        .expect("report path");
    assert_ne!(first.parent(), std::path::Path::new(second).parent());
    assert_eq!(fs::read(first).expect("first report"), bytes);
    assert_eq!(fs::read(second).expect("second report"), bytes);
}

#[test]
fn sarif_rejects_a_caller_named_destination() {
    let s = sample();
    let output = s.run(&["lint-tests", "--sarif", "output.sarif"]);
    assert_eq!(code(&output), 2);
    assert!(!s.dir.path().join("output.sarif").exists());
}
