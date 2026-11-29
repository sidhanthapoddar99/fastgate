//! `fast-gate home status` on a missing, a relative and a newer home.

mod common;

use common::{Sample, code, stderr};

#[test]
fn a_missing_home_is_reported_and_not_created() {
    let s = Sample::new();
    let (doc, out) = s.json(&["home", "status"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["home"]["exists"], false);
    assert_eq!(doc["home"]["source"], "variable");
    assert!(
        !s.home.path().join("fastgate").exists(),
        "status must not create the home"
    );
}

#[test]
fn an_empty_fastgate_home_exits_2() {
    let out = Sample::new().run_env(&["home", "status"], &[("FASTGATE_HOME", "")]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG5001]: "),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_relative_fastgate_home_is_taken_from_the_start_folder() {
    let s = Sample::new();
    let out = s.run_env(
        &["home", "status", "--json"],
        &[("FASTGATE_HOME", "rel/fg")],
    );
    assert_eq!(code(&out), 0);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let path = std::path::PathBuf::from(doc["home"]["path"].as_str().expect("path"));
    assert!(path.is_absolute(), "{}", path.display());
    assert!(path.ends_with("rel/fg"), "{}", path.display());
}

#[test]
fn a_newer_home_is_a_warning_in_status() {
    let s = Sample::new();
    let root = s.home.path().join("fastgate");
    std::fs::create_dir_all(&root).expect("mkdir");
    std::fs::write(root.join("VERSION"), "99\n").expect("write");
    let (doc, out) = s.json(&["home", "status"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["home"]["version"], 99);
    assert_eq!(doc["diagnostics"][0]["code"], "FG5003");
    assert_eq!(doc["diagnostics"][0]["severity"], "warning");
}
