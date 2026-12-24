//! Drive the real CLI and lease through Cargo and rustfmt's native result boundaries.

use crate::common::{Sample, code, git, write, write_script};
use serde_json::Value;
use std::fs;

const CONFIG: &str = r#"
[machine]
cpu = "2"
memory = "512MiB"

[boundary.lane-test]
paths = ["src/**", "Cargo*", "rust-toolchain.toml", "fastgate.toml", ".gitignore"]
[target.test]
runner = "command"
command = ["true"]
boundary = 'lane-test'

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
const CARGO_CLIPPY: &str = include_str!("rust_native/cargo-clippy.sh");
const CARGO: &str = include_str!("rust_native/cargo.sh");
const RUSTFMT: &str = include_str!("rust_native/rustfmt.sh");

#[cfg(unix)]
mod beside;
mod follow_ups;
#[cfg(unix)]
mod format_batches;
mod format_pass;
#[cfg(unix)]
mod gate_always;
mod gate_look;
mod home_builds;
mod lint_credit;
mod modules;
mod selection_reads;
mod without_paths;

fn project() -> Sample {
    configure_project(Sample::new())
}

fn configure_project(sample: Sample) -> Sample {
    let root = sample.dir.path();
    fs::create_dir(root.join("src")).unwrap();
    crate::common::write_project(root.join("fastgate.toml"), CONFIG).unwrap();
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
        ("cargo-clippy", CARGO_CLIPPY),
        ("clippy-driver", "#!/bin/sh\nexit 1\n"),
    ] {
        write_script(&bin.join(name), contents);
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Rust fixture"]);
    sample
}

fn report(sample: &Sample, args: &[&str], expected: i32) -> Value {
    report_with_env(sample, args, expected, &[])
}

fn report_with_env(sample: &Sample, args: &[&str], expected: i32, env: &[(&str, &str)]) -> Value {
    let defaults = [crate::common::LIGHT_JOBS];
    let output = sample.run_env(&[args, &["--json"]].concat(), &[&defaults, env].concat());
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(code(&output), expected, "{text}");
    serde_json::from_str(&text).expect("command report")
}

/// A lint that stood still behind a test build says so, since Clippy shares that build's folder.
#[test]
fn clippy_names_the_build_it_waited_for() {
    let sample = project();
    let source = sample.dir.path().join("src/lib.rs");
    let clippy = |doc: &Value| {
        let units = doc["units"].as_array().unwrap();
        let unit = units.iter().find(|unit| unit["name"] == "clippy").unwrap();
        assert_eq!(unit["status"], "passed", "{doc:#}");
        unit["waited_for_build_in"].clone()
    };
    fs::write(&source, format!("{LIB}// one\n")).unwrap();
    assert!(clippy(&report(&sample, &["lint"], 0)).is_null());
    fs::write(&source, format!("{LIB}// another-build-first\n")).unwrap();
    let doc = report(&sample, &["lint"], 0);
    let folder = clippy(&doc);
    assert!(
        folder.as_str().is_some_and(|f| f.contains("/rust-")),
        "{doc:#}"
    );
    fs::write(&source, format!("{LIB}// another-build-first, as text\n")).unwrap();
    let out = sample.run_env(&["lint"], &[crate::common::LIGHT_JOBS]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("  waited for another Cargo build in "),
        "{text}"
    );
}

#[test]
fn rust_native_fresh_full_gate_runs_identical_clippy_once() {
    let sample = project();
    let (doc, invocations) = fresh_gate_invocations(&sample);
    assert_eq!(invocations, 1, "{doc:#}");
    let rows = doc["rungs"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["status"] == "passed"), "{doc:#}");
    assert_eq!(rows[1]["details"]["outcome"], "checked");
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
        doc["rungs"][1]["details"]["shared_clippy"]["rust-types"],
        "clippy"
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
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let (doc, invocations) = fresh_gate_invocations(&sample);
    assert_eq!(invocations, 2, "{doc:#}");
}

fn fresh_gate_invocations(sample: &Sample) -> (Value, usize) {
    let path = sample.home.path().join("clippy-invocations");
    fs::write(&path, "").unwrap();
    let report = report_with_env(
        sample,
        &["gate", "--all"],
        0,
        &[("FG_FIXTURE_CLIPPY_INVOCATIONS", path.to_str().unwrap())],
    );
    (report, fs::read_to_string(path).unwrap().lines().count())
}

#[test]
fn rust_native_typecheck_needs_fresh_package_evidence_after_an_edit() {
    let sample = project();
    report(&sample, &["gate", "--all"], 0);
    sample.write("src/lib.rs", &format!("{LIB}// bad-type\n"));
    let doc = report(&sample, &["typecheck"], 1);
    assert_eq!(doc["units"][0]["status"], "failed", "{doc:#}");
    assert_eq!(doc["units"][0]["findings"][0]["rule"], "E0308");

    sample.write("src/lib.rs", &format!("{LIB}// no-package\n"));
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
    let first = report(&sample, &["lint", "format"], 0);
    assert_eq!(first["units"][0]["checked"], 1);
    let second = report(&sample, &["lint", "format"], 0);
    assert_eq!(second["units"][0]["checked"], 1, "{second:#}");

    let full = report(&sample, &["lint", "format", "--changed", "HEAD~1"], 1);
    assert_eq!(full["units"][0]["findings"][0]["file"], "src/child.rs");
}

#[test]
fn rust_native_refuses_cargo_source_drift() {
    let sample = project();
    sample.write("src/lib.rs", &format!("{LIB}// change-during-check\n"));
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

/// A gate's rung looks again after its tools ran even when every one of them failed, because a
/// failure on a moved source says nothing of the source the gate was asked about.
#[test]
fn a_gate_refuses_a_failed_check_whose_source_moved_while_it_ran() {
    let sample = project();
    sample.write(
        "src/lib.rs",
        &format!("{LIB}// change-during-check bad-type\n"),
    );
    let doc = report(&sample, &["gate", "--changed"], 3);
    let lint = &doc["rungs"][0];
    assert_eq!(lint["status"], "could-not-run", "{doc:#}");
    assert!(lint.to_string().contains("FG9013"), "{doc:#}");
}

/// A move that only the gate's look sees: Git's own exclude file, which the scan of the build's
/// sources leaves out. No test starts after it. A finding stands all the same, as it does for a
/// lone check, because no rule about ignored files takes it back.
#[test]
fn a_gate_refuses_a_check_whose_ignore_rules_moved_while_it_ran() {
    let sample = project();
    sample.write(
        "src/lib.rs",
        &format!("{LIB}// exclude-during-check bad-type\n"),
    );
    let doc = report(&sample, &["gate", "--changed"], 1);
    assert_eq!(doc["rungs"][0]["status"], "failed", "{doc:#}");
    sample.write("src/lib.rs", &format!("{LIB}// exclude-during-check\n"));
    let doc = report(&sample, &["gate", "--changed"], 3);
    let said = doc["diagnostics"].to_string();
    assert!(
        said.contains("FG9013") && said.contains("exclude"),
        "{doc:#}"
    );
    assert_eq!(doc["rungs"][2]["status"], "not-run", "{doc:#}");
}

/// The scan of the tool that ran beside it refuses the lint rung. The tests, which read the very
/// bytes that were there before, still say what they find.
#[test]
fn a_source_that_the_build_generates_again_leaves_the_tests_running() {
    let sample = project();
    sample.write("src/lib.rs", &format!("{LIB}// generated-during-check\n"));
    let doc = report(&sample, &["gate", "--changed"], 3);
    let lint = &doc["rungs"][0];
    assert!(lint.to_string().contains("scan refused"), "{doc:#}");
    assert_eq!(doc["rungs"][2]["status"], "passed", "{doc:#}");
}

/// A lint command unit, the rung's only work, adds a Rust file. The typecheck rung chose no work
/// before it ran, so the gate stops on the move rather than pass over the file.
#[test]
fn a_file_that_a_lint_command_unit_adds_stops_a_typecheck_rung_that_had_no_work() {
    let sample = project();
    let root = sample.dir.path();
    let (head, tail) = CONFIG.split_once("[target.clippy]").unwrap();
    let (_, tail) = tail.split_once("[target.rust-types]").unwrap();
    let notes = "[boundary.notes]\npaths = [\"note.txt\"]\n[target.note-command]\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"sh\", \"-c\", \"printf 'pub fn extra() {}\\\\n' > src/extra.rs\"]\nboundary = 'notes'\n\n";
    let config = format!("{head}{notes}[target.rust-types]{tail}");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(
        root,
        &["commit", "-qam", "a command unit alone on the lint rung"],
    );
    sample.write("note.txt", "a note\n");
    let doc = report(&sample, &["gate", "--changed"], 3);
    assert_eq!(doc["rungs"][1]["status"], "not-run", "{doc:#}");
    let said = doc["diagnostics"].to_string();
    assert!(
        said.contains("FG9013") && said.contains("src/extra.rs"),
        "{doc:#}"
    );
}

/// A gate in which nothing ran takes its tests from one look, which spoke for the checkout
/// then: only a process that ran may have written a file since.
#[test]
fn an_unchanged_gate_takes_its_tests_from_one_look() {
    use crate::analysis::gate::worker::{git_calls, recording_git};
    let sample = project();
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let env = [("PATH", path.as_str())];
    report_with_env(&sample, &["gate", "--all"], 0, &env);
    fs::write(calls.path().join("git.calls"), "").unwrap();
    let doc = report_with_env(&sample, &["gate", "--all"], 0, &env);
    let reused = doc["rungs"][0]["details"]["units"][0]["reused"].clone();
    assert!(!reused.is_null(), "{doc:#}");
    assert!(doc["lease"].is_null(), "{doc}");
    let looks = git_calls(calls.path())
        .iter()
        .filter(|call| call.contains("--ignored"))
        .count();
    // The gate's own look answers every rung, so no worker chooses its work again, and the lint
    // rung's first look takes what the look at the tests read.
    assert_eq!(looks, 4, "{doc}");
}

/// A lint command unit writes a file that the test target reads, after the supervisor chose and
/// answered the tests, so the test rung looks again and never passes on what it answered.
#[test]
fn a_test_input_that_a_lint_command_unit_writes_stops_the_test_rung() {
    let sample = project();
    let root = sample.dir.path();
    let (head, _) = CONFIG.split_once("[target.clippy]").unwrap();
    let unit = "[target.stamp]\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"sh\", \"-c\", \"date +%s%N > src/stamp.txt\"]\nboundary = 'lane-test'\n";
    let gate = "[gate]\nwithout = [\"typecheck\"]\n";
    let config = format!("{gate}{head}{unit}");
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    git(
        root,
        &[
            "commit",
            "-qam",
            "a lint command unit that writes a test input",
        ],
    );
    for _ in 0..2 {
        let doc = report(&sample, &["gate", "--all"], 3);
        let rungs = doc["rungs"].as_array().unwrap();
        let tests = rungs.iter().find(|rung| rung["name"] == "test").unwrap();
        assert_ne!(tests["status"], "passed", "{doc:#}");
        assert!(
            doc["diagnostics"].to_string().contains("changed"),
            "{doc:#}"
        );
    }
}

#[test]
fn rust_native_denies_json_warnings_even_when_cargo_exits_zero() {
    let sample = project();
    sample.write("src/lib.rs", &format!("{LIB}// warning-only\n"));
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
fn gate_counts_clippy_submodule_coverage_but_refuses_orphans() {
    let sample = project();
    let root = sample.dir.path();
    fs::write(root.join("build.rs"), "fn main() {}\n").unwrap();
    git(root, &["add", "build.rs"]);
    git(root, &["commit", "-qm", "declare a build script"]);
    fs::write(root.join("build.rs"), "fn main() { /* changed */ }\n").unwrap();
    write(root, "src/child.rs", "pub fn child() { /* changed */ }\n");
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
    crate::common::write_project(root.join("fastgate.toml"), without_format).unwrap();
    git(
        root,
        &["commit", "-qam", "use Clippy as the only lint unit"],
    );
    sample.write("src/lib.rs", &format!("{LIB}// bad-type\n"));
    let doc = report(&sample, &["gate", "--changed"], 1);
    let rows = doc["rungs"].as_array().unwrap();
    assert_eq!(rows[0]["status"], "failed");
    assert!(rows[1..].iter().all(|row| row["status"] == "not-run"));
    assert!(!doc.to_string().contains("FG9016"));
}
