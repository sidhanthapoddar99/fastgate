//! Drive the real CLI and lease through Cargo and rustfmt's native result boundaries.

use crate::common::{Sample, code, git};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const CONFIG: &str = r#"
[share]
cpu = "2"
memory = "512MiB"

[target.test]
runner = "command"
command = ["true"]
owns = ["src/**", "Cargo*", "rust-toolchain.toml", "fastgate.toml", ".gitignore"]

[target.clippy]
runner = "clippy"
rung = "lint"
follows = ["test"]
timeout = "15s"
version = "0.1.100"
cache-inputs = "declared"

[target.rust-types]
runner = "clippy"
rung = "typecheck"
follows = ["test"]
timeout = "15s"
version = "0.1.100"
cache-inputs = "declared"

[target.format]
runner = "rustfmt"
rung = "format"
follows = ["test"]
timeout = "15s"
version = "1.11.0-stable"
cache-inputs = "declared"
"#;

const LIB: &str = "mod child;\npub fn value() -> i32 {\n    1\n}\n";
const CARGO: &str = include_str!("rust_native/cargo.sh");
const RUSTFMT: &str = include_str!("rust_native/rustfmt.sh");

mod follow_ups;
mod modules;
mod pregate;
mod reuse_review;
mod worktrees;

fn project() -> Sample {
    configure_project(Sample::new())
}

fn configure_project(sample: Sample) -> Sample {
    let root = sample.dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("fastgate.toml"), CONFIG).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("Cargo.lock"), "version = 4\n").unwrap();
    fs::write(root.join("src/lib.rs"), LIB).unwrap();
    fs::write(root.join("src/child.rs"), "pub fn child() {}\n").unwrap();
    fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.100.1-test-fixture\"\n",
    )
    .unwrap();
    let bin = sample
        .home
        .path()
        .join(".rustup/toolchains/1.100.1-test-fixture/bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, contents) in [
        ("cargo", CARGO),
        ("rustfmt", RUSTFMT),
        ("rustc", "#!/bin/sh\nexit 1\n"),
        ("cargo-clippy", "#!/bin/sh\nexit 1\n"),
        ("clippy-driver", "#!/bin/sh\nexit 1\n"),
    ] {
        executable(&bin.join(name), contents);
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Rust fixture"]);
    sample
}

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn report(sample: &Sample, args: &[&str], expected: i32) -> Value {
    report_with_env(sample, args, expected, &[])
}

fn report_with_env(sample: &Sample, args: &[&str], expected: i32, env: &[(&str, &str)]) -> Value {
    let defaults = [
        crate::common::LIGHT_JOBS,
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
    ];
    let output = sample.run_env(&[args, &["--json"]].concat(), &[&defaults, env].concat());
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(code(&output), expected, "{text}");
    serde_json::from_str(&text).expect("command report")
}

#[test]
fn rust_native_gate_credits_the_lint_run_for_typecheck() {
    let sample = project();
    let doc = report(&sample, &["gate", "--all"], 0);
    let rows = doc["rungs"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["status"] == "passed"), "{doc:#}");
    let lint_run = rows[0]["details"]["lease"].as_str().unwrap();
    assert_eq!(rows[1]["details"]["outcome"], "checked");
    assert_eq!(
        rows[1]["details"]["cache"][0]["why"],
        format!("reused Clippy pass from lint run {lint_run}")
    );
}

#[test]
fn rust_native_fresh_full_gate_runs_identical_clippy_once() {
    let sample = project();
    let (doc, invocations) = fresh_gate_invocations(&sample);
    assert_eq!(invocations, 1, "{doc:#}");
    let lint = &doc["rungs"][0]["details"]["units"];
    let types = &doc["rungs"][1]["details"]["units"];
    let clippy = lint
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["name"] == "clippy")
        .unwrap();
    assert_eq!(types[0]["name"], "rust-types");
    assert_eq!(types[0]["status"], "passed");
    assert_eq!(types[0]["checked"], clippy["checked"]);
    assert_eq!(
        doc["rungs"][1]["details"]["cache"][0]["decision"],
        "bypassed"
    );
}

#[test]
fn rust_native_fresh_gate_runs_clippy_separately_at_different_timeouts() {
    let sample = project();
    let (lint, types) = CONFIG.split_once("[target.rust-types]").unwrap();
    let config = format!(
        "{lint}[target.rust-types]{}",
        types.replacen("15s", "16s", 1)
    );
    fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, invocations) = fresh_gate_invocations(&sample);
    assert_eq!(invocations, 2, "{doc:#}");
}

fn fresh_gate_invocations(sample: &Sample) -> (Value, usize) {
    let path = sample.home.path().join("clippy-invocations");
    fs::write(&path, "").unwrap();
    let report = report_with_env(
        sample,
        &["gate", "--all", "--no-cache"],
        0,
        &[("FG_FIXTURE_CLIPPY_INVOCATIONS", path.to_str().unwrap())],
    );
    (report, fs::read_to_string(path).unwrap().lines().count())
}

#[test]
fn rust_native_typecheck_needs_fresh_package_evidence_after_an_edit() {
    let sample = project();
    report(&sample, &["gate", "--all"], 0);
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// bad-type\n"),
    )
    .unwrap();
    let doc = report(&sample, &["typecheck"], 1);
    assert_eq!(doc["units"][0]["status"], "failed", "{doc:#}");
    assert_eq!(doc["units"][0]["findings"][0]["rule"], "E0308");

    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// no-package\n"),
    )
    .unwrap();
    let doc = report(&sample, &["typecheck"], 3);
    assert_eq!(doc["units"][0]["status"], "not-run", "{doc:#}");
}

#[test]
fn rust_native_rustfmt_checks_only_the_changed_file_and_binds_that_scope() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("src/child.rs"), "// formatter-fault\n").unwrap();
    git(root, &["commit", "-qam", "pre-existing format issue"]);
    fs::write(root.join("src/lib.rs"), format!("{LIB}// edit\n")).unwrap();
    crate::common::warm::settle_inputs(&sample, &[]);
    let first = report(&sample, &["lint", "format"], 0);
    assert_eq!(first["units"][0]["checked"], 1);
    let second = report(&sample, &["lint", "format"], 0);
    assert_eq!(second["cache"][0]["decision"], "hit", "{second:#}");

    let full = report(&sample, &["lint", "format", "--changed", "HEAD~1"], 1);
    assert_eq!(full["units"][0]["findings"][0]["file"], "src/child.rs");
}

#[test]
fn rust_native_refuses_cargo_source_drift() {
    let sample = project();
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// change-during-check\n"),
    )
    .unwrap();
    let doc = report(&sample, &["typecheck"], 3);
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG9013"),
        "{doc:#}"
    );
}

#[test]
fn rust_native_denies_json_warnings_even_when_cargo_exits_zero() {
    let sample = project();
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// warning-only\n"),
    )
    .unwrap();
    let doc = report(&sample, &["typecheck"], 1);
    let warning = doc["units"][0]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|finding| finding["rule"] == "dead_code")
        .expect("native warning");
    assert_eq!(warning["level"], "warning");
    assert_eq!(doc["units"][0]["checked"], 2);
}

#[test]
fn rust_native_gate_bypasses_lint_cache_for_rerun_and_merge() {
    let sample = project();
    crate::common::warm::settle_inputs(&sample, &[]);
    report(&sample, &["gate", "--all"], 0);
    let cached = report(&sample, &["gate", "--all"], 0);
    let decisions = |doc: &Value| {
        doc["rungs"][0]["details"]["cache"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["decision"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(decisions(&cached), ["hit", "hit"]);

    for (args, env) in [
        (vec!["gate", "--all", "--rerun"], vec![]),
        (vec!["gate", "--all"], vec![("CTL_MERGE", "1")]),
    ] {
        let mut env = env;
        env.extend([
            crate::common::LIGHT_JOBS,
            ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ]);
        let (doc, output) = sample.json_env(&args, &env);
        assert_eq!(code(&output), 0, "{doc:#}");
        assert_eq!(decisions(&doc), ["bypassed", "bypassed"], "{doc:#}");
    }
}

#[test]
fn gate_counts_clippy_submodule_coverage_but_refuses_orphans() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("build.rs"), "fn main() {}\n").unwrap();
    git(root, &["add", "build.rs"]);
    git(root, &["commit", "-qm", "declare a build script"]);
    fs::write(root.join("build.rs"), "fn main() { /* changed */ }\n").unwrap();
    fs::write(
        root.join("src/child.rs"),
        "pub fn child() { /* changed */ }\n",
    )
    .unwrap();
    let doc = report(&sample, &["gate", "--changed"], 0);
    assert_eq!(doc["rungs"][0]["status"], "passed");
    assert_eq!(doc["rungs"][1]["status"], "passed");
    fs::write(root.join("src/orphan.rs"), "pub fn orphan() {}\n").unwrap();
    let doc = report(&sample, &["gate", "--changed"], 3);
    for rung in &doc["rungs"].as_array().unwrap()[..2] {
        assert_eq!(rung["status"], "could-not-run");
        let diagnostics = rung["details"]["diagnostics"].to_string();
        assert!(diagnostics.contains("src/orphan.rs"), "{rung}");
        assert!(!diagnostics.contains("src/child.rs"), "{rung}");
    }
}

#[test]
fn a_rust_compile_error_stops_the_changed_ladder() {
    let sample = project();
    let root = sample.dir.path();
    let (without_format, _) = CONFIG.split_once("[target.format]").unwrap();
    fs::write(root.join("fastgate.toml"), without_format).unwrap();
    git(
        root,
        &["commit", "-qam", "use Clippy as the only lint unit"],
    );
    fs::write(
        sample.dir.path().join("src/lib.rs"),
        format!("{LIB}// bad-type\n"),
    )
    .unwrap();
    let doc = report(&sample, &["gate", "--changed"], 1);
    let rows = doc["rungs"].as_array().unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert!(rows[1..].iter().all(|row| row["status"] == "not-run"));
    assert!(!doc.to_string().contains("FG9016"));
}
