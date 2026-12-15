//! A unit that took an earlier unit's version answer leans on the scan window, so a window that
//! could not be read fails the command; with no kept answer, the same scan only warns.

use super::{fixture, fs};
use crate::common::{Sample, code, git};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;

/// The fixture with a second Ruff unit that starts the same launch from the same folder, an edit
/// both units check, and a file in the project the scan window cannot read.
fn two_units_and_an_unreadable_file() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let config = root.join("fastgate.toml");
    let units = fs::read_to_string(&config).unwrap();
    let first = units.find("[target.python]").expect("the fixture's unit");
    let second = units[first..].replace("[target.python]", "[target.python-again]");
    fs::write(&config, format!("{units}{second}")).unwrap();
    git(root, &["add", "fastgate.toml"]);
    git(
        root,
        &["commit", "-qm", "a second unit over the same launch"],
    );
    let unreadable = root.join("unreadable.txt");
    fs::write(&unreadable, "a fixture input\n").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    fs::write(root.join("app/a.py"), "edited\n").unwrap();
    sample
}

fn version_probes(sample: &Sample) -> usize {
    let calls = fs::read_to_string(sample.dir.path().join(".git/calls.log")).unwrap_or_default();
    calls
        .lines()
        .filter(|call| call.ends_with(" --version"))
        .count()
}

fn scan_refused(doc: &Value) -> bool {
    doc.to_string().contains("scan refused: permission denied")
}

#[test]
fn a_kept_version_with_an_unreadable_scan_window_fails_the_command() {
    let sample = two_units_and_an_unreadable_file();
    let (doc, out) = sample.json(&["lint"]);
    assert_eq!(version_probes(&sample), 1, "{doc}");
    assert_eq!(code(&out), 3, "{doc}");
    assert!(scan_refused(&doc), "{doc}");
}

#[test]
fn without_a_kept_version_an_unreadable_scan_window_only_warns() {
    let sample = two_units_and_an_unreadable_file();
    let (doc, out) = sample.json(&["lint", "python"]);
    assert_eq!(version_probes(&sample), 1, "{doc}");
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["units"][0]["status"], "failed", "{doc}");
    assert!(scan_refused(&doc), "{doc}");
}
