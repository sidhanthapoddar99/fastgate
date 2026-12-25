//! A rustfmt unit that its last pass answers, and what takes that answer away. Only a check of the
//! whole unit keeps or takes a pass, so each one here is a full gate.

use super::{fs, project, report};
use crate::common::Sample;
use serde_json::Value;

/// The format unit's row in a full gate, which ends with `exit`.
#[track_caller]
fn format(sample: &Sample, exit: i32) -> Value {
    let doc = report(sample, &["gate", "--all"], exit);
    let units = doc["rungs"][0]["details"]["units"].as_array();
    let mut units = units.unwrap_or_else(|| panic!("{doc:#}")).iter();
    units
        .find(|unit| unit["name"] == "app.format")
        .unwrap()
        .clone()
}

/// A green gate, and one that the pass of the first answers.
#[track_caller]
fn settled(sample: &Sample, why: &str) {
    let first = format(sample, 0);
    assert!(first["reused"].is_null(), "{why}: {first:#}");
    let second = format(sample, 0);
    assert!(!second["reused"].is_null(), "{why}: {second:#}");
    assert_eq!(first["checked"], second["checked"], "{why}");
}

#[test]
fn an_unchanged_format_unit_is_answered_until_a_source_or_a_config_changes() {
    let sample = project();
    settled(&sample, "the first gate");
    sample.write("src/child.rs", "pub fn child() {}\n// formatter-fault\n");
    let unit = format(&sample, 1);
    assert_eq!(unit["status"], "failed", "{unit:#}");
    sample.write("src/child.rs", "pub fn child() {}\n// two\n");
    settled(&sample, "another source");
    let manifest = "[package]\nname = \"fixture\"\nversion = \"0.2.0\"\nedition = \"2024\"\n";
    sample.write("Cargo.toml", manifest);
    settled(&sample, "the manifest that gives the edition");
    sample.write("rustfmt.toml", "max_width = 90\n");
    settled(&sample, "a new config");
    sample.write("rustfmt.toml", "max_width = 80\n");
    settled(&sample, "an edited config");
    // rustfmt also takes the config of the person, which no file of the checkout names.
    let own = sample.home.path().join(".config/rustfmt");
    fs::create_dir_all(&own).unwrap();
    fs::remove_file(sample.dir.path().join("rustfmt.toml")).unwrap();
    let unit = format(&sample, 0);
    assert!(!unit["reused"].is_null(), "the pass of before: {unit:#}");
    fs::write(own.join("rustfmt.toml"), "max_width = 70\n").unwrap();
    settled(&sample, "the person's own config");
}

#[test]
fn an_edit_that_rustfmt_never_reads_keeps_the_pass() {
    let sample = project();
    sample.write("notes.txt", "one\n");
    settled(&sample, "the first gate");
    sample.write("notes.txt", "two\n");
    let unit = format(&sample, 0);
    assert!(!unit["reused"].is_null(), "{unit:#}");
}

/// The key cannot hold `.git/format-fails`. The red check here looks at the changed files alone.
#[test]
fn a_finding_in_the_changed_files_takes_the_pass_of_the_whole_unit() {
    let sample = project();
    sample.write("src/child.rs", "pub fn child() {}\n// changed\n");
    settled(&sample, "the first gate");
    fs::write(sample.dir.path().join(".git/format-fails"), "").unwrap();
    let doc = report(&sample, &["lint", "app.format"], 1);
    assert_eq!(doc["units"][0]["status"], "failed", "{doc:#}");
    let unit = format(&sample, 1);
    assert_eq!(unit["status"], "failed", "{unit:#}");
}
