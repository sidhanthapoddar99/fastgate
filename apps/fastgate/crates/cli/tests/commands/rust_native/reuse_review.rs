//! Inputs that affect a Clippy verdict independently of the Rust files it checked.

use super::{CONFIG, LIB, git, project, report};
use crate::common::Sample;
use serde_json::Value;
use std::{fs, path::Path};

const FULL_GATE: &[&str] = &["gate", "--all"];
const BYPASS_GATE: &[&str] = &["gate", "--all", "--rerun"];
const HEADER: &str = "pub const HEADER: &[u8; 1] = include_bytes!(\"flag.bin\");\n";
const BUILD_MODE: &str = r#"fn main() {
    println!("cargo::rerun-if-changed=generator.mode");
    let mode = std::fs::read_to_string("generator.mode").unwrap();
    assert_eq!(mode.trim(), "ready", "generator.mode must contain ready");
}
"#;
const BUILD_BANNER: &str = r#"fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("banner.txt"), "generated banner\n").unwrap();
}
"#;

fn ignore(root: &Path, path: &str) {
    let file = root.join(".gitignore");
    let previous = fs::read_to_string(&file).unwrap();
    fs::write(file, format!("{previous}/{path}\n")).unwrap();
}

fn commit(root: &Path) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "set up compiler inputs"]);
}

fn lint(doc: &Value) -> &Value {
    &doc["rungs"][0]
}

fn clippy_decision(doc: &Value, expected: &str) {
    let cache = lint(doc)["details"]["cache"].as_array().unwrap();
    let decision = cache
        .iter()
        .find(|entry| entry["target"] == "clippy")
        .and_then(|entry| entry["decision"].as_str());
    assert_eq!(decision, Some(expected), "{doc:#}");
}

fn warm(sample: &Sample) {
    report(sample, FULL_GATE, 0);
    report(sample, FULL_GATE, 0);
    clippy_decision(&report(sample, FULL_GATE, 0), "hit");
}

fn assert_lint_failure(doc: &Value, finding: &str) {
    let lint = lint(doc);
    assert_eq!(lint["status"], "failed", "{lint:#}");
    let findings = &lint["details"]["units"][0]["findings"];
    assert!(findings.to_string().contains(finding), "{lint:#}");
}

fn requires_fresh_failure(sample: &Sample, finding: &str) {
    assert_lint_failure(&report(sample, BYPASS_GATE, 1), finding);
    let doc = report(sample, FULL_GATE, 1);
    assert_lint_failure(&doc, finding);
    clippy_decision(&doc, "miss");
}

#[test]
#[ignore = "requires reuse to bind recorded reads of Git-ignored compiler data"]
fn ignored_non_rust_dependency_invalidates_a_clippy_hit() {
    let sample = project();
    let root = sample.dir.path();
    let flag = "src/flag.bin";
    ignore(root, flag);
    fs::write(root.join("src/lib.rs"), format!("{LIB}{HEADER}")).unwrap();
    commit(root);
    fs::write(root.join(flag), b"x").unwrap();
    git(root, &["check-ignore", "--", flag]);
    warm(&sample);

    fs::write(root.join(flag), b"xx").unwrap();
    requires_fresh_failure(&sample, "E0308");
}

#[test]
fn a_warmed_text_dependency_stays_out_of_clippy_coverage() {
    let sample = project();
    let root = sample.dir.path();
    let (clippy, _) = CONFIG.split_once("[target.format]").unwrap();
    fs::write(root.join("fastgate.toml"), clippy).unwrap();
    fs::write(root.join("src/sample.rs"), "fn sample() {}\n").unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{LIB}pub const SAMPLE: &str = include_str!(\"sample.rs\");\n// fixture-deps: src/sample.rs\n"),
    )
    .unwrap();
    commit(root);
    warm(&sample);

    fs::write(root.join("src/sample.rs"), "fn broken( {\n").unwrap();
    let doc = report(&sample, &["gate", "--changed"], 3);
    for rung in &doc["rungs"].as_array().unwrap()[..2] {
        assert_eq!(rung["status"], "could-not-run", "{rung:#}");
        assert!(
            rung["details"]["diagnostics"]
                .to_string()
                .contains("src/sample.rs"),
            "{rung:#}"
        );
    }
}

fn add_path_dependency(root: &Path) {
    let config = CONFIG.replace(
        "runner = \"clippy\"",
        "runner = \"clippy\"\nargs = [\"--package=app\"]",
    );
    fs::write(root.join("fastgate.toml"), config).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = ['model']\n[package]\nname = \"app\"\nedition = '2024'\n[dependencies]\nmodel = { path = 'model' }\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("model/src")).unwrap();
    fs::write(
        root.join("model/Cargo.toml"),
        "[package]\nname = \"model\"\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(root.join("model/src/lib.rs"), HEADER).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{LIB}pub use model::HEADER;\n"),
    )
    .unwrap();
}

#[test]
#[ignore = "requires reuse to bind reads by an unselected path dependency"]
fn ignored_dep_info_input_of_an_unselected_path_dependency_invalidates_a_hit() {
    let sample = project();
    let root = sample.dir.path();
    let flag = "model/src/flag.bin";
    add_path_dependency(root);
    ignore(root, flag);
    commit(root);
    fs::write(root.join(flag), b"x").unwrap();
    git(root, &["check-ignore", "--", flag]);
    warm(&sample);

    fs::write(root.join(flag), b"xx").unwrap();
    requires_fresh_failure(&sample, "model/src/lib.rs");
}

#[test]
#[ignore = "requires reuse to bind reads made when a Cargo build script executes"]
fn ignored_build_script_execution_input_invalidates_a_clippy_hit() {
    let sample = project();
    let root = sample.dir.path();
    let mode = "generator.mode";
    fs::write(root.join("build.rs"), BUILD_MODE).unwrap();
    ignore(root, mode);
    commit(root);
    fs::write(root.join(mode), "ready\n").unwrap();
    git(root, &["check-ignore", "--", mode]);
    warm(&sample);

    fs::write(root.join(mode), "invalid\n").unwrap();
    requires_fresh_failure(&sample, "generator.mode must contain ready");
}

#[test]
fn a_cold_build_can_read_its_own_generated_input_and_pass() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("build.rs"), BUILD_BANNER).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{LIB}pub const BANNER: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/banner.txt\"));\n"),
    )
    .unwrap();
    commit(root);
    let doc = report(&sample, FULL_GATE, 0);
    assert_eq!(lint(&doc)["status"], "passed", "{doc:#}");
}
