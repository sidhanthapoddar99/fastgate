//! Permanent proofs for the Rust stale-build guard on Clippy (`fastgate lint` and `fastgate
//! typecheck`): restored-mtime warnings and cross-crate type errors must rebuild and fail,
//! JSON output must validate against `lint.json`/`typecheck.json`, and unchanged reruns must
//! stay clean without spurious retries.

mod passes;
mod shared;
#[cfg(target_os = "linux")]
mod toolchain;

use super::{commit_workspace, write_with_restored_mtime};
use crate::commands::schemas::{bundled, check, validator};
use crate::common::cargo::write_workspace;
use crate::common::{self, Sample};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const CLIPPY_CONFIG: &str = r#"
[share]
cpu = "2"
memory = "1GiB"

[boundary.sources]
paths = ["mathlib/**", "leaf/**", "Cargo*", "rust-toolchain.toml", "fastgate.toml", ".gitignore"]

[target.test]
boundary = "sources"
runner = "command"
command = ["true"]

[target.clippy]
boundary = "sources"
runner = "clippy"
rung = "lint"
follows = ["test"]
timeout = "30s"
version = "0.1.100"

[target.rust-types]
boundary = "sources"
runner = "clippy"
rung = "typecheck"
follows = ["test"]
timeout = "30s"
version = "0.1.100"
"#;

fn host_rustup_home() -> String {
    std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".rustup")))
        .expect("host RUSTUP_HOME or HOME")
        .to_string_lossy()
        .into_owned()
}

fn clippy_workspace(mathlib_src: &str, leaf_src: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_test_project(root.join("fastgate.toml"), CLIPPY_CONFIG).unwrap();
    fs::write(
        root.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.100.1\"\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    let crates = [
        ("mathlib", "", mathlib_src),
        (
            "leaf",
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            leaf_src,
        ),
    ];
    write_workspace(root, &crates);
    commit_workspace(root);
    sample
}

fn run_native_json(sample: &Sample, args: &[&str]) -> (i32, Value) {
    run_native_json_with(sample, args, &[])
}

fn run_native_json_with(sample: &Sample, args: &[&str], given: &[(&str, &str)]) -> (i32, Value) {
    run_native_json_in(sample, sample.dir.path(), args, given)
}

fn run_native_json_in(
    sample: &Sample,
    folder: &Path,
    args: &[&str],
    given: &[(&str, &str)],
) -> (i32, Value) {
    let rustup = host_rustup_home();
    let mut env = vec![
        common::LIGHT_JOBS,
        ("RUSTUP_HOME", rustup.as_str()),
        ("CARGO_BUILD_JOBS", "2"),
    ];
    env.extend(given);
    let mut full: Vec<&str> = args.to_vec();
    full.push("--json");
    let out = sample.run_in(folder, &full, &env);
    let code = common::code(&out);
    let stdout = common::stdout(&out);
    let doc: Value = serde_json::from_str(&stdout).unwrap_or_else(|why| {
        panic!(
            "invalid JSON ({why}):\nstdout: {stdout}\nstderr: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (code, doc)
}

fn run_native_text(sample: &Sample, args: &[&str]) -> (i32, String) {
    let rustup = host_rustup_home();
    let env = [
        common::LIGHT_JOBS,
        ("RUSTUP_HOME", rustup.as_str()),
        ("CARGO_BUILD_JOBS", "2"),
    ];
    let out = sample.run_env(args, &env);
    (common::code(&out), common::stdout(&out))
}

#[test]
fn clippy_lint_restored_mtime_warning_is_caught_and_unchanged_rerun_stays_clean() {
    let clean_math = "pub fn value(x: i32) -> i32 { x + 1 }\n";
    let warn_math = "pub fn value(x: i32) -> i32 { x + 0 }\n";
    let clean_leaf = "pub fn check() -> i32 { mathlib::value(2) }\n";
    let sample = clippy_workspace(clean_math, clean_leaf);
    let root = sample.dir.path();

    let (rc1, r1) = run_native_json(&sample, &["lint", "clippy", "--changed", "HEAD~1"]);
    assert_eq!(rc1, 0, "clean lint run 1 failed: {r1}");
    check(&validator(&bundled("lint.json")), &r1, "lint.json clean");
    assert!(r1["units"][0].get("stale_build_guard").is_none(), "{r1}");

    // Unchanged rerun must trust recorded check units with zero retries.
    let (rc2, r2) = run_native_json(&sample, &["lint", "clippy", "--changed", "HEAD~1"]);
    assert_eq!(rc2, 0, "clean lint run 2 failed: {r2}");
    assert!(
        r2["units"][0].get("stale_build_guard").is_none(),
        "unchanged Clippy rerun must not trigger guard retry: {r2}"
    );

    // Same-length edit introducing `clippy::identity_op` with mtime restored.
    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), warn_math);

    let (rc3, r3) = run_native_json(&sample, &["lint", "clippy", "--changed", "HEAD~1"]);
    assert_eq!(
        rc3, 1,
        "restored-mtime Clippy warning must fail lint, not pass stale: {r3}"
    );
    check(
        &validator(&bundled("lint.json")),
        &r3,
        "lint.json with guard",
    );
    let guard = &r3["units"][0]["stale_build_guard"];
    assert_eq!(guard["retried"], Value::Bool(true), "{r3}");
    assert!(guard["total_units"].as_u64().unwrap_or(0) >= 1, "{r3}");
    assert!(
        guard["files"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "mathlib/src/lib.rs")),
        "guard should name mathlib/src/lib.rs: {r3}"
    );

    // Repeat run without further edits still fails cleanly with no guard retry.
    let (rc4, r4) = run_native_json(&sample, &["lint", "clippy", "--changed", "HEAD~1"]);
    assert_eq!(rc4, 1, "{r4}");
    assert!(r4["units"][0].get("stale_build_guard").is_none(), "{r4}");
}

#[test]
fn clippy_typecheck_restored_mtime_dependency_type_error_is_caught_and_reported_in_text() {
    let clean_math = "pub fn value() -> i32 { 3 }\n";
    let broken_math = "pub fn value() -> u32 { 3 }\n";
    let clean_leaf = "pub fn check() -> i32 { mathlib::value() }\n";
    let sample = clippy_workspace(clean_math, clean_leaf);
    let root = sample.dir.path();

    let (rc1, r1) = run_native_json(&sample, &["typecheck", "rust-types", "--changed", "HEAD~1"]);
    assert_eq!(rc1, 0, "clean typecheck run 1 failed: {r1}");
    check(
        &validator(&bundled("typecheck.json")),
        &r1,
        "typecheck.json clean",
    );
    assert!(r1["units"][0].get("stale_build_guard").is_none(), "{r1}");

    // Same-length type change (`i32` -> `u32`) in dependency with mtime restored breaks `leaf`.
    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), broken_math);

    let (rc2, r2) = run_native_json(&sample, &["typecheck", "rust-types", "--changed", "HEAD~1"]);
    assert_eq!(
        rc2, 1,
        "restored-mtime type error in dep must fail typecheck: {r2}"
    );
    check(
        &validator(&bundled("typecheck.json")),
        &r2,
        "typecheck.json with guard",
    );
    let guard = &r2["units"][0]["stale_build_guard"];
    assert_eq!(guard["retried"], Value::Bool(true), "{r2}");
    assert!(
        guard["files"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "mathlib/src/lib.rs")),
        "guard should name mathlib/src/lib.rs: {r2}"
    );

    // Restore clean code, run once to record, then repeat restored-mtime break and check text output.
    fs::write(root.join("mathlib/src/lib.rs"), clean_math).unwrap();
    // Its pass would answer without Cargo, whose folder then holds nothing stale.
    let args = [
        "typecheck",
        "rust-types",
        "--changed",
        "HEAD~1",
        "--no-cache",
    ];
    let (rc3, _) = run_native_json(&sample, &args);
    assert_eq!(rc3, 0);
    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), broken_math);
    let (rc4, text) = run_native_text(&sample, &["typecheck", "rust-types", "--changed", "HEAD~1"]);
    assert_eq!(rc4, 1, "{text}");
    assert!(
        text.contains("stale-build guard:"),
        "plain text output should mention stale-build guard:\n{text}"
    );
}

/// The triple of the compiler the fixture's toolchain runs.
fn host_triple(sample: &Sample) -> String {
    let out = std::process::Command::new("rustc")
        .arg("-vV")
        .env("RUSTUP_HOME", host_rustup_home())
        .current_dir(sample.dir.path())
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let host = text.lines().find_map(|line| line.strip_prefix("host: "));
    host.expect("rustc names its host").to_owned()
}

#[test]
fn clippy_for_a_named_target_catches_a_restored_mtime_type_error() {
    let clean_math = "pub fn value() -> i32 { 3 }\n";
    let broken_math = "pub fn value() -> u32 { 3 }\n";
    let clean_leaf = "pub fn check() -> i32 { mathlib::value() }\n";
    let sample = clippy_workspace(clean_math, clean_leaf);
    let root = sample.dir.path();
    let triple = host_triple(&sample);
    let config = format!(
        "{CLIPPY_CONFIG}\n[target.rust-cross]\nboundary = \"sources\"\nrunner = \"clippy\"\nrung = \"typecheck\"\nfollows = [\"test\"]\ntimeout = \"30s\"\nversion = \"0.1.100\"\nargs = [\"--target={triple}\"]\n"
    );
    crate::common::write_test_project(root.join("fastgate.toml"), config).unwrap();
    commit_workspace(root);
    let args = ["typecheck", "rust-cross", "--changed", "HEAD~1"];

    let (rc1, r1) = run_native_json(&sample, &args);
    assert_eq!(rc1, 0, "clean typecheck for {triple} failed: {r1}");

    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), broken_math);
    let (rc2, r2) = run_native_json(&sample, &args);
    assert_eq!(
        rc2, 1,
        "restored-mtime type error for {triple} must fail: {r2}"
    );
    let guard = &r2["units"][0]["stale_build_guard"];
    assert_eq!(guard["retried"], Value::Bool(true), "{r2}");

    let (rc3, r3) = run_native_json(&sample, &args);
    assert_eq!(rc3, 1, "the failure is never stored as a pass: {r3}");
}

#[test]
fn clippy_for_a_target_the_toolchain_lacks_could_not_run() {
    let sample = clippy_workspace("pub fn value() -> i32 { 3 }\n", "pub fn check() {}\n");
    let root = sample.dir.path();
    let config = format!(
        "{CLIPPY_CONFIG}\n[target.rust-cross]\nboundary = \"sources\"\nrunner = \"clippy\"\nrung = \"typecheck\"\nfollows = [\"test\"]\ntimeout = \"30s\"\nversion = \"0.1.100\"\nargs = [\"--target=x86_64-nowhere-none\"]\n"
    );
    crate::common::write_test_project(root.join("fastgate.toml"), config).unwrap();
    commit_workspace(root);
    let (rc, doc) = run_native_json(&sample, &["typecheck", "rust-cross", "--changed", "HEAD~1"]);
    assert_eq!(rc, 3, "{doc}");
    assert!(
        doc.to_string()
            .contains("rustup target add x86_64-nowhere-none"),
        "{doc}"
    );
}

/// A finding in a build script, which every sample has.
const BUILD_SCRIPT: &str = "fn main() { assert!(std::env::args().count() + 0 > 0); }\n";
/// A finding in code that no test build holds. The first is a warning, so the crate still builds and
/// Cargo repeats it later. Clippy denies the second, so the crate's build fails.
const WARNED: (&str, &str) = ("clippy::needless_return", "i32 { return x; }");
const DENIED: (&str, &str) = ("clippy::eq_op", "bool { x == x }");

/// A workspace with a profile override for one of its crates, and one lint unit at its root for
/// each of `selections`, each a list of Clippy arguments.
fn units_at_one_root(all_targets: bool, body: &str, selections: [&str; 2]) -> Sample {
    let sample = clippy_workspace("", "pub fn check() -> i32 { mathlib::value() }\n");
    let root = sample.dir.path();
    let library = format!(
        "#[cfg(not(test))]\npub fn same(x: i32) -> {body}\npub fn value() -> i32 {{ 3 }}\n"
    );
    fs::write(root.join("mathlib/build.rs"), BUILD_SCRIPT).unwrap();
    fs::write(root.join("mathlib/src/lib.rs"), library).unwrap();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let profile = "\n[profile.dev.package.mathlib]\nopt-level = 1\n";
    fs::write(root.join("Cargo.toml"), manifest + profile).unwrap();
    let (before, _) = CLIPPY_CONFIG.split_once("[target.clippy]").unwrap();
    let unit = |(at, args): (usize, &str)| {
        format!(
            "[target.lint-{at}]\nboundary = \"sources\"\nrunner = \"clippy\"\nrung = \"lint\"\nargs = [{args}]\nfollows = [\"test\"]\ntimeout = \"30s\"\nversion = \"0.1.100\"\n"
        )
    };
    let units: String = selections.into_iter().enumerate().map(unit).collect();
    let config = format!("[rust]\nall-targets = {all_targets}\n{before}{units}");
    crate::common::write_test_project(root.join("fastgate.toml"), config).unwrap();
    commit_workspace(root);
    sample
}

/// Each unit's status and the Clippy rules it found, in the order of the units.
fn lints(doc: &Value) -> Vec<(&str, BTreeSet<&str>)> {
    let mut units = Vec::new();
    for unit in doc["units"].as_array().unwrap() {
        let findings = unit["findings"].as_array().unwrap().iter();
        let rules = findings.filter_map(|finding| finding["rule"].as_str());
        let clippy = rules.filter(|rule| rule.starts_with("clippy::"));
        units.push((unit["status"].as_str().unwrap(), clippy.collect()));
    }
    units
}

/// Clippy with `--no-deps` skips the lints of a crate that it builds only for another one, and
/// Cargo then calls that build fresh for the crate's own unit.
fn a_finding_shows_in_its_own_unit_alone(
    all_targets: bool,
    (rule, body): (&str, &str),
    selections: [&str; 2],
    math_at: usize,
) {
    let mut expected = [("passed", BTreeSet::new()), ("passed", BTreeSet::new())];
    expected[math_at] = ("failed", BTreeSet::from([rule, "clippy::identity_op"]));
    let sample = units_at_one_root(all_targets, body, selections);
    // The second run finds every crate built.
    for _ in 0..2 {
        let (rc, doc) = run_native_json(&sample, &["lint", "--changed", "HEAD~1"]);
        let case = format!("all-targets {all_targets}, {rule}, {selections:?}: {doc}");
        assert_eq!(rc, 1, "{case}");
        assert_eq!(lints(&doc), expected, "{case}");
    }
}

/// The arguments of a unit that checks one crate.
const OF_LEAF: &str = "\"--package=leaf\"";
const OF_MATH: &str = "\"--package=mathlib\"";

#[test]
fn a_warning_shows_in_its_own_unit_alone_with_all_targets() {
    a_finding_shows_in_its_own_unit_alone(true, WARNED, [OF_LEAF, OF_MATH], 1);
}

#[test]
fn a_warning_shows_in_its_own_unit_alone_without_all_targets() {
    a_finding_shows_in_its_own_unit_alone(false, WARNED, [OF_LEAF, OF_MATH], 1);
}

#[test]
fn a_warning_shows_in_the_unit_of_the_workspace_alone_with_all_targets() {
    a_finding_shows_in_its_own_unit_alone(true, WARNED, [OF_LEAF, ""], 1);
}

#[test]
fn a_warning_shows_in_the_unit_of_the_workspace_alone_without_all_targets() {
    a_finding_shows_in_its_own_unit_alone(false, WARNED, [OF_LEAF, ""], 1);
}

#[test]
fn a_denied_finding_shows_in_its_own_unit_alone_when_the_other_builds_the_crate_first() {
    a_finding_shows_in_its_own_unit_alone(false, DENIED, [OF_LEAF, OF_MATH], 1);
}

#[test]
fn a_denied_finding_shows_in_its_own_unit_alone_when_that_unit_builds_the_crate_first() {
    a_finding_shows_in_its_own_unit_alone(true, DENIED, [OF_MATH, OF_LEAF], 0);
}
