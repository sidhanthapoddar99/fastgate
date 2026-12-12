//! A target that used another target's shared Cargo build during a run never rebuilds because of
//! an edit; instead it stores its pass only when its inputs at worker start match the
//! coordinator's starting snapshot and the builder's compiler matches. Otherwise it stores no
//! pass and the run emits one warning naming the affected targets.

mod edges;
mod guards;
mod kept_passes;
mod review_cases;

use super::rust_group::{calls, recording, target};
use crate::common::{Sample, code, fixture, git, scratch_runtime, stderr};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) const PASS_3: &str = "pub fn value() -> i32 { 3 }\n";
pub(super) const FAIL_4: &str = "pub fn value() -> i32 { 4 }\n";
pub(super) const LEAF2_ASSERT_3: &str =
    "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n";
pub(super) const WARNING_CODE: &str = "FG6034";

pub(super) fn write_crate(root: &Path, rel: &str, extra: &str, lib_rs: &str) {
    let dir = root.join(rel);
    let name = Path::new(rel)
        .file_name()
        .and_then(|n| n.to_str())
        .expect("crate name");
    fs::create_dir_all(dir.join("src")).expect("src dir");
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
    )
    .expect("manifest");
    fs::write(dir.join("src/lib.rs"), lib_rs).expect("lib.rs");
}

pub(super) fn finish_workspace_with_ignore(root: &Path, ignore: &str) {
    fs::write(root.join(".gitignore"), ignore).expect("gitignore");
    let lock = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo generate-lockfile");
    assert!(
        lock.status.success(),
        "cargo generate-lockfile failed: {}",
        String::from_utf8_lossy(&lock.stderr)
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "shared-build-pass fixture"]);
}

pub(super) fn finish_workspace(root: &Path) {
    finish_workspace_with_ignore(root, "/target\n");
}

pub(super) fn two_leaf_workspace(fastgate_toml: &str, leaf_rs: &str, leaf2_rs: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), fastgate_toml).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2']\n",
    )
    .expect("workspace");
    write_crate(root, "mathlib", "", PASS_3);
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        leaf_rs,
    );
    write_crate(
        root,
        "leaf2",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        leaf2_rs,
    );
    finish_workspace(root);
    sample
}

/// Runs `action_body` once in `leaf`'s test, keeping the once-marker inside ignored `target/` so
/// the marker itself never changes the checkout's file list.
pub(super) fn leaf_test_running_once(action_body: &str) -> String {
    format!(
        r#"#[test]
fn witness() {{
    assert_eq!(mathlib::value(), 3);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let once = root.join("target/.fastgate-test-did-edit");
    if !once.exists() {{
        {action_body}
        let _ = std::fs::create_dir_all(once.parent().unwrap());
        std::fs::write(&once, "1").unwrap();
    }}
}}
"#
    )
}

fn stable_command(dir: &Path, home: &Path, path: &str) -> (Command, tempfile::TempDir) {
    let (mut cmd, rt) = fixture::command(dir, &home.join("fastgate"));
    let shared = home.join("runtime");
    fs::create_dir_all(&shared).expect("runtime dir");
    cmd.env("FASTGATE_PRIVATE_QUEUE", &shared)
        .env("FG_TEST_RUNTIME", scratch_runtime(&shared))
        .env("PATH", path);
    (cmd, rt)
}

/// Runs `fastgate run` in plain text mode in `dir` and returns `(exit_code, stdout, stderr)`.
pub(super) fn run_text_in(
    dir: &Path,
    home: &Path,
    words: &[&str],
    path: &str,
) -> (i32, String, String) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(words.iter().copied())
        .chain(["--no-fail-fast"])
        .collect();
    let (mut cmd, _rt) = stable_command(dir, home, path);
    let out = cmd.args(&args).output().expect("run fastgate");
    (
        code(&out),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr(&out),
    )
}

/// Runs `fastgate run --json --no-fail-fast` in `dir`, keeping `FASTGATE_PRIVATE_QUEUE` and
/// `FG_TEST_RUNTIME` stable across runs on the same `home` so Rust verdict keys match.
pub(super) fn run_json_in(dir: &Path, home: &Path, words: &[&str], path: &str) -> (Value, i32) {
    let args: Vec<&str> = ["run"]
        .into_iter()
        .chain(words.iter().copied())
        .chain(["--json", "--no-fail-fast"])
        .collect();
    let (mut cmd, _rt) = stable_command(dir, home, path);
    let out = cmd.args(&args).output().expect("run fastgate");
    let raw = String::from_utf8_lossy(&out.stdout);
    let doc: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("bad json: {e}\nstdout={raw}\nstderr={}", stderr(&out)));
    (doc, code(&out))
}

pub(super) fn run(sample: &Sample, words: &[&str], path: &str) -> (Value, i32) {
    run_json_in(sample.dir.path(), sample.home.path(), words, path)
}

pub(super) fn assert_one_stale_warning(doc: &Value, expected_targets: &[&str]) {
    let warnings: Vec<&Value> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter(|d| d["code"] == WARNING_CODE)
        .collect();
    assert_eq!(
        warnings.len(),
        1,
        "expected exactly one {WARNING_CODE} warning: {doc}"
    );
    let warning = warnings[0];
    assert_eq!(warning["severity"], "warning", "{warning}");
    let cause = warning["cause"].as_str().unwrap_or("");
    for name in expected_targets {
        assert!(
            cause.contains(name),
            "warning must name target `{name}`: {warning}"
        );
    }
}

pub(super) fn assert_no_stale_warning(doc: &Value) {
    let warnings: Vec<&Value> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter(|d| d["code"] == WARNING_CODE)
        .collect();
    assert!(
        warnings.is_empty(),
        "expected no {WARNING_CODE} warning: {warnings:?}"
    );
}

/// Standard Round 3 expectation after an edit during a run:
/// 1. First run keeps the tests' own passing exit code (0) and does NOT rebuild mid-run.
/// 2. Follow-up run of the same selection (`selection`) must rebuild and fail on `leaf2` — never
///    reusing a stored false pass under the group key.
/// 3. The first run stores no pass for `leaf2` and says so: in the target's own note when the edit
///    came after it had started, else in the run's one warning.
pub(super) fn assert_warned_not_stored_and_next_run_fails(
    dir: &Path,
    home: &Path,
    tools: &Path,
    path: &str,
    selection: &[&str],
    first_doc: &Value,
    first_exit: i32,
) {
    assert_eq!(
        first_exit, 0,
        "first run keeps the tests' own exit code: {first_doc}"
    );
    assert_eq!(
        target(first_doc, "leaf2")["status"],
        "passed",
        "{first_doc}"
    );
    assert_eq!(
        calls(tools).len(),
        1,
        "first run must not rebuild Cargo mid-run: {:?}",
        calls(tools)
    );

    let (second_doc, second_exit) = run_json_in(dir, home, selection, path);
    assert_eq!(
        second_exit, 1,
        "follow-up run of {selection:?} must rebuild and fail, never reusing a false pass: {second_doc}"
    );
    assert_ne!(
        target(&second_doc, "leaf2")["status"],
        "passed",
        "leaf2 must not pass on follow-up run (not reuse a false pass): {second_doc}"
    );
    assert!(
        target(&second_doc, "leaf2")["reused"].is_null(),
        "leaf2 must not reuse a stored pass: {second_doc}"
    );
    assert!(
        calls(tools).len() >= 2,
        "follow-up run must call Cargo to rebuild: {:?}",
        calls(tools)
    );
    let note = target(first_doc, "leaf2")["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(
        !note.contains("a verified pass was stored"),
        "leaf2 must not store a pass: {first_doc}"
    );
    if !note.contains("changed during the command") {
        assert_one_stale_warning(first_doc, &["leaf2"]);
    }
}

#[test]
fn queued_target_warns_stores_no_pass_and_next_run_fails() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
";
    let leaf_rs = leaf_test_running_once(
        r#"std::fs::write(root.join("mathlib/src/lib.rs"), "pub fn value() -> i32 { 4 }\n").unwrap();"#,
    );
    let sample = two_leaf_workspace(config, &leaf_rs, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());

    let (doc, exit) = run(&sample, &["leaf", "leaf2", "--why"], &path);
    assert_warned_not_stored_and_next_run_fails(
        sample.dir.path(),
        sample.home.path(),
        tools.path(),
        &path,
        &["leaf", "leaf2"],
        &doc,
        exit,
    );
    let why = target(&doc, "leaf2")["cache"]["why"].as_str().unwrap_or("");
    assert!(
        why.contains("files changed") && !why.contains("compiler"),
        "file edit must report files changed, not compiler: {doc}"
    );
    let warning = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == WARNING_CODE)
        .unwrap();
    let cause = warning["cause"].as_str().unwrap_or("");
    assert!(
        cause.contains("files changed") && !cause.contains("compiler"),
        "file edit FG6034 must say files changed, not compiler: {warning}"
    );
}

#[test]
fn warning_appears_once_in_plain_text_and_names_all_affected_targets() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
[target.leaf3]
runner = 'rust'
packages = ['leaf3']
lib = true
cache-inputs = 'declared'
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2', 'leaf3']\n",
    )
    .expect("workspace");
    write_crate(root, "mathlib", "", PASS_3);
    let leaf_rs = leaf_test_running_once(
        r#"std::fs::write(root.join("mathlib/src/lib.rs"), "pub fn value() -> i32 { 4 }\n").unwrap();"#,
    );
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        &leaf_rs,
    );
    for name in ["leaf2", "leaf3"] {
        write_crate(
            root,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            LEAF2_ASSERT_3,
        );
    }
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (exit, out, err) =
        run_text_in(root, sample.home.path(), &["leaf", "leaf2", "leaf3"], &path);
    assert_eq!(
        exit, 0,
        "text run keeps tests' exit code: out={out}\nstderr={err}"
    );
    let combined = format!("{out}\n{err}");
    assert_eq!(
        combined.matches(WARNING_CODE).count(),
        1,
        "expected exactly one {WARNING_CODE} warning in text mode:\nstdout={out}\nstderr={err}"
    );
    assert!(
        combined.contains("leaf2") && combined.contains("leaf3"),
        "text warning must name both affected targets:\nstdout={out}\nstderr={err}"
    );
    let (second_doc, second_exit) = run(&sample, &["leaf", "leaf2", "leaf3"], &path);
    assert_eq!(second_exit, 1, "follow-up run must fail: {second_doc}");
    for name in ["leaf2", "leaf3"] {
        assert_eq!(
            target(&second_doc, name)["status"],
            "failed",
            "{second_doc}"
        );
        assert!(
            target(&second_doc, name)["reused"].is_null(),
            "{second_doc}"
        );
    }
}

#[test]
fn target_after_step_stores_no_pass_and_next_run_fails() {
    let config = "
[step.prep]
command = ['true']
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
needs = ['prep']
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
needs = ['prep']
cache-inputs = 'declared'
";
    let leaf_rs = leaf_test_running_once(
        r#"std::fs::write(root.join("mathlib/src/lib.rs"), "pub fn value() -> i32 { 4 }\n").unwrap();"#,
    );
    let sample = two_leaf_workspace(config, &leaf_rs, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());

    let (doc, exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(calls(tools.path()).len(), 1, "{doc}");
    let (second_doc, second_exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_eq!(
        second_exit, 1,
        "follow-up run of leaf2 must rebuild and fail: {second_doc}"
    );
}

#[test]
fn edit_during_cargo_build_warns_stores_no_pass_and_next_run_fails() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
[target.trailer]
runner = 'rust'
packages = ['trailer']
lib = true
cache-inputs = 'declared'
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2', 'trailer']\n",
    )
    .expect("workspace");
    write_crate(root, "mathlib", "", PASS_3);
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    write_crate(
        root,
        "leaf2",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        LEAF2_ASSERT_3,
    );
    write_crate(
        root,
        "trailer",
        "[build-dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() {}\n",
    );
    fs::write(
        root.join("trailer/build.rs"),
        format!(
            r#"fn main() {{
    assert_eq!(mathlib::value(), 3);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let once = root.join("target/.fastgate-midbuild-edit");
    if !once.exists() {{
        let _ = std::fs::create_dir_all(once.parent().unwrap());
        std::fs::write(&once, "1").unwrap();
        std::fs::write(root.join("mathlib/src/lib.rs"), {FAIL_4:?}).unwrap();
    }}
}}
"#
        ),
    )
    .expect("trailer/build.rs");
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["leaf", "leaf2", "trailer"], &path);
    assert_warned_not_stored_and_next_run_fails(
        root,
        sample.home.path(),
        tools.path(),
        &path,
        &["leaf", "leaf2", "trailer"],
        &doc,
        exit,
    );
}

#[test]
fn edit_put_back_before_second_target_warns_and_stores_no_pass() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
";
    let leaf_rs = leaf_test_running_once(
        r#"
        let path = root.join("mathlib/src/lib.rs");
        std::fs::write(&path, "pub fn value() -> i32 { 4 }\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&path, "pub fn value() -> i32 { 3 }\n").unwrap();
        "#,
    );
    let sample = two_leaf_workspace(config, &leaf_rs, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());

    let (doc, exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(calls(tools.path()).len(), 1, "must not rebuild mid-run");
    assert_one_stale_warning(&doc, &["leaf2"]);

    // Because leaf2 did not store a pass, the follow-up run of the same selection must run fresh.
    let (second_doc, second_exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_eq!(second_exit, 0, "{second_doc}");
    assert!(
        target(&second_doc, "leaf2")["reused"].is_null(),
        "leaf2 must not reuse a pass from a run where mathlib was edited and put back: {second_doc}"
    );
}

#[test]
fn new_file_before_second_target_warns_stores_no_pass_and_next_run_fails() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
cache-inputs = 'declared'
";
    let leaf_rs = leaf_test_running_once(
        r##"
        let tests = root.join("leaf2/tests");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(tests.join("added.rs"), "#[test]\nfn added_fails() { panic!(\"added\"); }\n").unwrap();
        "##,
    );
    let sample = two_leaf_workspace(config, &leaf_rs, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());

    let (doc, exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_warned_not_stored_and_next_run_fails(
        sample.dir.path(),
        sample.home.path(),
        tools.path(),
        &path,
        &["leaf", "leaf2"],
        &doc,
        exit,
    );
}

#[test]
fn deleted_file_before_second_target_warns_stores_no_pass_and_next_run_fails() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2']\n",
    )
    .expect("workspace");
    write_crate(root, "mathlib", "", "include!(\"val.in\");\n");
    fs::write(root.join("mathlib/src/val.in"), PASS_3).expect("val.in");
    let leaf_rs = leaf_test_running_once(
        r#"std::fs::remove_file(root.join("mathlib/src/val.in")).unwrap();"#,
    );
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        &leaf_rs,
    );
    write_crate(
        root,
        "leaf2",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        LEAF2_ASSERT_3,
    );
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_warned_not_stored_and_next_run_fails(
        root,
        sample.home.path(),
        tools.path(),
        &path,
        &["leaf", "leaf2"],
        &doc,
        exit,
    );
}
