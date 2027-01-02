//! A run of an older fastgate than the newest one on this computer names both versions. The newer
//! one is a file that the home's record names, as its own first run would have left it: a
//! development build, which the tests run, is installed by nobody and records nothing.

use super::update::later;
use crate::common::{Sample, code, conforms, product_version, stderr, stdout};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn record(s: &Sample) -> PathBuf {
    s.home.path().join("fastgate/program.json")
}

/// Records the fastgate `version` at `program`, whose file is made here.
pub(crate) fn installs(s: &Sample, program: &Path, version: &str) {
    std::fs::write(program, version).expect("the newer program");
    let file = fastgate_base::own_program::stamp(program).expect("its file");
    let said = json!({"version": version, "program": program, "file": file});
    std::fs::write(record(s), said.to_string()).expect("the record");
}

/// What a run says about a newer `version` at `program`.
pub(crate) fn said(version: &str, program: &Path) -> String {
    let (have, program) = (product_version(), program.display());
    format!("this run uses fastgate {have}, but {version} is installed: {program}")
}

/// The whole text of `fastgate run` with `args`, which ends with `exit`.
#[track_caller]
fn text(s: &Sample, args: &[&str], exit: i32) -> String {
    let out = s.run(&[&["run"], args].concat());
    assert_eq!(code(&out), exit, "{}{}", stdout(&out), stderr(&out));
    stdout(&out)
}

/// A project with one check that passes and one that fails, whose home is set up.
fn project() -> Sample {
    let s = Sample::new();
    s.config(&[(
        "boundaries/all.yaml",
        "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n  \
         red: { type: test, run: ['false'], reads: [] }\n",
    )]);
    text(&s, &["all.t"], 0);
    s
}

#[test]
fn a_run_of_the_older_of_two_versions_names_both_and_keeps_its_exit() {
    let (s, new) = (project(), later(1));
    let program = s.home.path().join("newer-fastgate");
    installs(&s, &program, &new);
    let line = said(&new, &program);
    for (check, exit) in [("all.t", 0), ("all.red", 1)] {
        let shown = text(&s, &[check], exit);
        let lines = shown.lines().filter(|one| *one == line);
        assert_eq!(lines.count(), 1, "{shown}");

        let (doc, out) = s.json(&["run", check]);
        assert_eq!(code(&out), exit, "{doc:#}");
        conforms(&s, &["run"], &doc);
        let expected = json!({
            "this_run": product_version(),
            "version": new,
            "program": program,
            "line": line,
        });
        assert_eq!(doc["newer_fastgate"], expected, "{doc:#}");
    }
    assert_eq!(text(&s, &["all.t", "--headless"], 0), "");
}

#[test]
fn a_run_says_nothing_where_no_newer_version_is_installed() {
    let s = project();
    let program = s.home.path().join("newer-fastgate");
    let quiet = |what: &str| {
        let shown = text(&s, &["all.t"], 0);
        assert!(!shown.contains("is installed"), "{what}: {shown}");
        let (doc, _) = s.json(&["run", "all.t"]);
        assert_eq!(doc["newer_fastgate"], Value::Null, "{what}: {doc:#}");
    };
    quiet("no record");
    assert!(!record(&s).exists(), "a development build is no install");
    for version in [product_version().as_str(), "0.0.1"] {
        installs(&s, &program, version);
        quiet(version);
    }
    installs(&s, &program, &later(1));
    std::fs::remove_file(&program).expect("removed");
    quiet("the newer one was removed");
    installs(&s, &program, &later(1));
    let other = s.home.path().join("other");
    std::fs::write(&other, "0.0.1").expect("an older program");
    std::fs::rename(other, &program).expect("in its place");
    quiet("another file took its place");
}
