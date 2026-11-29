//! What leaves a unit: its cache entries and its SARIF, each refusing what it cannot vouch for.

use fast_gate_findings::{Cache, Digest, Finding, Level, UnitResult, digest, sarif};
use std::time::{Duration, Instant};

#[test]
fn a_short_key_is_a_miss_not_a_panic() {
    // A key is a digest by its type, so a short one cannot reach the cache at all.
    assert!(Digest::parse("a").is_none());
    assert!(Digest::parse(&"ab".repeat(32)).is_some());
}

#[test]
fn a_link_in_the_cache_folders_is_never_followed() {
    let dir = tempfile::tempdir().expect("temp");
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("v1")).expect("link");
    let cache = Cache::new(dir.path().to_path_buf());
    let key = digest(b"k");
    assert!(
        cache.put(&key, &[]).is_err(),
        "a write through a link is refused"
    );
    assert_eq!(
        std::fs::read_dir(elsewhere.path()).expect("read").count(),
        0
    );
}

#[test]
fn a_pipe_where_an_entry_belongs_is_a_miss_that_never_blocks() {
    let dir = tempfile::tempdir().expect("temp");
    let cache = Cache::new(dir.path().to_path_buf());
    let key = digest(b"k");
    let folder = dir.path().join("v1").join(&key.as_str()[..2]);
    std::fs::create_dir_all(&folder).expect("mkdir");
    let status = std::process::Command::new("mkfifo")
        .arg(folder.join(&key.as_str()[2..]))
        .status()
        .expect("mkfifo");
    assert!(status.success());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(cache.get(&key));
    });
    let start = Instant::now();
    let got = rx.recv_timeout(Duration::from_secs(5));
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "the read blocked on the pipe"
    );
    assert_eq!(got.expect("an answer"), None);
}

#[test]
fn sarif_marks_a_unit_that_did_not_run_as_not_executed() {
    let mut stopped = UnitResult::new("api-ruff", "ruff");
    stopped.version = Some("0.17.6".into());
    let stopped = stopped.not_run(fast_gate_diag::Diagnostic::error(
        &fast_gate_diag::codes::lint::TOOL_TIMEOUT,
        "api-ruff: ruff ran past 600s and was stopped",
    ));
    let log = sarif::log(&[stopped]);
    let run = &log["runs"][0];
    assert_eq!(
        run["invocations"][0]["executionSuccessful"], false,
        "{log:#}"
    );
}

#[test]
fn sarif_locations_are_encoded_uris() {
    let mut r = UnitResult::new("u", "ruff");
    r.version = Some("1".into());
    let mut f = Finding::new(Level::Error, "m");
    f.file = Some("dir/a b#c%.py".into());
    r.findings.push(f);
    let log = sarif::log(&[r.judged()]);
    let uri = &log["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"]
        ["uri"];
    assert_eq!(uri, "dir/a%20b%23c%25.py");
}

#[test]
fn a_sarif_log_meets_the_sarif_schema() {
    let text = include_str!("fixtures/sarif-schema-2.1.0.json");
    let schema: serde_json::Value = serde_json::from_str(text).expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    let mut ran = UnitResult::new("api-ruff", "ruff").complete();
    ran.version = Some("0.17.6".into());
    let mut f = Finding::new(Level::Warning, "w");
    f.file = Some("/outside/a b.py".into());
    f.line = Some(3);
    f.column = Some(1);
    f.rule = Some("F401".into());
    ran.findings.push(f);
    let stopped = UnitResult::new("web-tsc", "tsc").not_run(fast_gate_diag::Diagnostic::error(
        &fast_gate_diag::codes::lint::TOOL_MISSING,
        "web-tsc: tsc could not start",
    ));
    let log = sarif::log(&[ran.judged(), stopped.judged()]);
    let errors: Vec<String> = validator.iter_errors(&log).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}");
}
