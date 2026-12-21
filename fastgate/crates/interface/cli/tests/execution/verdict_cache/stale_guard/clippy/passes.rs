//! A Clippy unit whose last pass answers it, and the edits that must take that answer away.

use super::{clippy_workspace, run_native_json};
use crate::common::{Sample, commit};
use serde_json::Value;
use std::fs;

/// A crate whose lints depend on a file it compiles in, on its build script and what that reads, on
/// `clippy.toml` and on a feature. Each edit in [`EDITS`] makes a check fail.
const MATHLIB: &str = r#"const WORDS: &str = include_str!("../words.txt");
const _: () = assert!(WORDS.len() == 4);
#[cfg(feature = "extra")]
pub fn extra(x: i32) -> i32 { x + 0 }
pub fn sum(a: i32, b: i32) -> i32 { a + b }
pub fn value() -> i32 { 3 }
"#;

const BUILD: &str = r#"fn main() {
    println!("cargo::rerun-if-changed=../shared.in");
    println!("cargo::rerun-if-changed=build.rs");
    assert_eq!(std::fs::read_to_string("../shared.in").unwrap(), "good\n");
}
"#;

/// Each file, what stands there while the check is green, and what makes it red.
const EDITS: [(&str, &str, &str); 6] = [
    ("mathlib/words.txt", "four", "fives"),
    (
        "mathlib/build.rs",
        BUILD,
        "fn main() { assert!(std::env::args().count() + 0 > 0); }\n",
    ),
    ("shared.in", "good\n", "bad\n"),
    (
        "clippy.toml",
        "too-many-arguments-threshold = 7\n",
        "too-many-arguments-threshold = 1\n",
    ),
    (
        "mathlib/Cargo.toml",
        "[package]\nname = \"mathlib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\nextra = []\n",
        "[package]\nname = \"mathlib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = [\"extra\"]\nextra = []\n",
    ),
    // The last, because `leaf` alone turns red.
    (
        "mathlib/src/lib.rs",
        MATHLIB,
        "pub fn value() -> u32 { 3 }\n",
    ),
];

fn workspace() -> Sample {
    let sample = clippy_workspace(MATHLIB, "pub fn check() -> i32 { mathlib::value() }\n");
    let root = sample.dir.path();
    for (file, good, _) in EDITS {
        fs::write(root.join(file), good).unwrap();
    }
    commit(root, "a green workspace");
    sample
}

/// The exit code of a check, its one unit, and what to show when a proof fails.
fn lint(sample: &Sample) -> (i32, Value, String) {
    let (exit, doc) = run_native_json(sample, &["lint", "clippy", "--changed", "HEAD~1"]);
    let shown = format!("{} {}", doc["units"][0], doc["diagnostics"]);
    (exit, doc["units"][0].clone(), shown)
}

#[test]
fn an_unchanged_clippy_unit_is_answered_by_its_last_pass() {
    let sample = workspace();
    let (exit, first, shown) = lint(&sample);
    assert_eq!(exit, 0, "{shown}");
    assert!(first["reused"].is_null(), "{shown}");
    let (exit, second, shown) = lint(&sample);
    assert_eq!(exit, 0, "{shown}");
    assert!(second["reused"]["origin"].is_string(), "{shown}");
    for key in ["status", "version", "files", "checked", "findings"] {
        assert_eq!(first[key], second[key], "{key}: {shown}");
    }
}

#[test]
fn an_edit_to_anything_the_build_read_takes_a_clippy_pass_away() {
    let sample = workspace();
    let root = sample.dir.path();
    let (exit, _, shown) = lint(&sample);
    assert_eq!(exit, 0, "{shown}");
    for (file, good, bad) in EDITS {
        let (_, unit, shown) = lint(&sample);
        assert!(!unit["reused"].is_null(), "before {file}: {shown}");
        fs::write(root.join(file), bad).unwrap();
        let (exit, _, shown) = lint(&sample);
        assert_eq!(exit, 1, "{file}: {shown}");
        fs::write(root.join(file), good).unwrap();
        let (exit, _, shown) = lint(&sample);
        assert_eq!(exit, 0, "{file} restored: {shown}");
    }
}
