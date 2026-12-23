//! A target that used another target's shared Cargo build during a run never rebuilds because of
//! an edit; instead it stores its pass only when its inputs at worker start match the
//! coordinator's starting snapshot and the builder's compiler matches. Otherwise it stores no
//! pass and the run emits one warning naming the affected targets.

mod cold_build;
mod edges;
mod guards;
mod kept_passes;
mod new_machine;
mod no_step_parts;
mod review_cases;

use super::rust_group::{calls, logged, recording};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, code, commit, document, stderr, stdout, target, write};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) const PASS_3: &str = "pub fn value() -> i32 { 3 }\n";
pub(super) const FAIL_4: &str = "pub fn value() -> i32 { 4 }\n";
pub(super) const LEAF2_ASSERT_3: &str =
    "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n";
pub(super) const WARNING_CODE: &str = "FG6034";

pub(super) const ONE_THREAD: &str = "[share]\ncpu = '1'\n";
pub(super) const DECLARED: &str = "cache-inputs = 'declared'\n";
/// The end of the manifest of a crate that uses `mathlib`.
pub(super) const USES_MATHLIB: &str = "[dependencies]\nmathlib = { path = '../mathlib' }\n";

/// A target for the library of each of the crates `names`, with `settings`.
pub(super) fn targets(names: &[&str], settings: &str) -> String {
    names
        .iter()
        .map(|name| {
            format!(
                "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n{settings}"
            )
        })
        .collect()
}

/// A committed checkout, the folder fastgate runs in, and a `cargo` that records its calls.
pub(super) struct Checkout {
    pub sample: Sample,
    dir: PathBuf,
    tools: tempfile::TempDir,
    path: String,
}

impl Checkout {
    /// A workspace of `crates`, as [`write_workspace`] takes them. `prepare` adds to it before
    /// the commit.
    pub(super) fn new(
        config: &str,
        crates: &[(&str, &str, &str)],
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let sample = Sample::new();
        let root = sample.dir.path().to_owned();
        write(&root, "fastgate.toml", &crate::common::bounded(config));
        write(&root, ".gitignore", "/target\n");
        write_workspace(&root, crates);
        prepare(&root);
        generate_lockfile(&root);
        commit(&root, "shared-build-pass fixture");
        Self::at(sample, root)
    }

    /// `leaf` and then `leaf2`, with these library sources, and the `mathlib` they use.
    pub(super) fn two_leaves(config: &str, leaf: &str, leaf2: &str) -> Self {
        let crates = [
            ("mathlib", "", PASS_3),
            ("leaf", USES_MATHLIB, leaf),
            ("leaf2", USES_MATHLIB, leaf2),
        ];
        Self::new(config, &crates, |_| {})
    }

    pub(super) fn at(sample: Sample, dir: PathBuf) -> Self {
        let tools = tempfile::tempdir().expect("tools");
        let path = recording(tools.path());
        Self {
            sample,
            dir,
            tools,
            path,
        }
    }

    fn command(&self, words: &[&str]) -> std::process::Command {
        let mut cmd = self.sample.kept_command();
        cmd.current_dir(&self.dir)
            .env("PATH", &self.path)
            .arg("run")
            .args(words)
            .arg("--no-fail-fast");
        cmd
    }

    /// Runs `fastgate run` with `words`, its targets and any flags.
    pub(super) fn run(&self, words: &[&str]) -> (Value, i32) {
        self.run_env(words, &[])
    }

    pub(super) fn run_env(&self, words: &[&str], env: &[(&str, &str)]) -> (Value, i32) {
        let mut cmd = self.command(words);
        let out = cmd.arg("--json").envs(env.iter().copied()).output();
        document(&out.expect("run fastgate"))
    }

    /// The exit code of a run in plain text mode, and its stdout and stderr.
    pub(super) fn run_text(&self, words: &[&str]) -> (i32, String, String) {
        let out = self.command(words).output().expect("run fastgate");
        (code(&out), stdout(&out), stderr(&out))
    }

    /// The test builds Cargo was asked for so far.
    pub(super) fn builds(&self) -> Vec<String> {
        calls(self.tools.path())
    }

    /// The metadata questions Cargo was asked so far.
    pub(super) fn metadata(&self) -> Vec<String> {
        logged(self.tools.path(), "metadata")
    }

    /// Standard expectation after an edit during a run of `selection`, which gave `first_doc`:
    /// 1. The run keeps the tests' own passing exit code (0) and does NOT rebuild mid-run.
    /// 2. The next run of the same selection must rebuild and fail on `leaf2` — never reusing a
    ///    stored false pass under the group key.
    /// 3. The first run stores no pass for `leaf2` and says so: in the target's own note when the
    ///    edit came after it had started, else in the run's one warning.
    pub(super) fn assert_not_stored(
        &self,
        selection: &[&str],
        (first_doc, first_exit): &(Value, i32),
    ) {
        assert_eq!(
            *first_exit, 0,
            "first run keeps the tests' own exit code: {first_doc}"
        );
        assert_eq!(
            target(first_doc, "leaf2")["status"],
            "passed",
            "{first_doc}"
        );
        let builds = self.builds();
        assert_eq!(
            builds.len(),
            1,
            "first run must not rebuild Cargo mid-run: {builds:?}"
        );

        let (second_doc, second_exit) = self.run(selection);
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
        let builds = self.builds();
        assert!(
            builds.len() >= 2,
            "follow-up run must call Cargo to rebuild: {builds:?}"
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
}

/// `leaf`'s test makes `edit` once, after the build that `leaf2` shares and before `leaf2` starts.
/// Checks that no pass is stored for `leaf2`, and gives that run's report. `prepare` adds to the
/// workspace before the commit.
pub(super) fn check_edit_is_not_stored(
    config: &str,
    prepare: impl FnOnce(&Path),
    edit: &str,
) -> Value {
    let leaf = leaf_test_running_once(edit);
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, &*leaf),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let checkout = Checkout::new(config, &crates, prepare);
    let selection = ["leaf", "leaf2"];
    let first = checkout.run(&selection);
    checkout.assert_not_stored(&selection, &first);
    first.0
}

/// The targets `leaf` and then `leaf2`, with `settings`, in a run of one thread.
pub(super) fn two_targets(settings: &str) -> String {
    format!("{ONE_THREAD}{}", targets(&["leaf", "leaf2"], settings))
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

/// The cause of the run's stale-build warning.
pub(super) fn stale_cause(doc: &Value) -> &str {
    let mut list = doc["diagnostics"].as_array().expect("diagnostics").iter();
    let warning = list.find(|d| d["code"] == WARNING_CODE).expect("a warning");
    warning["cause"].as_str().unwrap_or("")
}

const EDIT_MATHLIB: &str =
    r#"std::fs::write(root.join("mathlib/src/lib.rs"), "pub fn value() -> i32 { 4 }\n").unwrap();"#;

#[test]
fn queued_target_warns_stores_no_pass_and_next_run_fails() {
    let leaf = leaf_test_running_once(EDIT_MATHLIB);
    let checkout = Checkout::two_leaves(&two_targets(DECLARED), &leaf, LEAF2_ASSERT_3);
    let first = checkout.run(&["leaf", "leaf2", "--why"]);
    checkout.assert_not_stored(&["leaf", "leaf2"], &first);
    let doc = first.0;
    let why = target(&doc, "leaf2")["cache"]["why"].as_str().unwrap_or("");
    assert!(
        why.contains("files changed") && !why.contains("compiler"),
        "file edit must report files changed, not compiler: {doc}"
    );
    let cause = stale_cause(&doc);
    assert!(
        cause.contains("files changed") && !cause.contains("compiler"),
        "file edit FG6034 must say files changed, not compiler: {cause}"
    );
}

#[test]
fn warning_appears_once_in_plain_text_and_names_all_affected_targets() {
    let names = ["leaf", "leaf2", "leaf3"];
    let config = format!("{ONE_THREAD}{}", targets(&names, DECLARED));
    let leaf = leaf_test_running_once(EDIT_MATHLIB);
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, &*leaf),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
        ("leaf3", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let checkout = Checkout::new(&config, &crates, |_| {});
    let (exit, out, err) = checkout.run_text(&names);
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
    let (second_doc, second_exit) = checkout.run(&names);
    assert_eq!(second_exit, 1, "follow-up run must fail: {second_doc}");
    for name in ["leaf2", "leaf3"] {
        let row = target(&second_doc, name);
        assert_eq!(row["status"], "failed", "{second_doc}");
        assert!(row["reused"].is_null(), "{second_doc}");
    }
}

#[test]
fn target_after_step_stores_no_pass_and_next_run_fails() {
    let settings = format!("needs = ['prep']\n{DECLARED}");
    let config = format!(
        "[step.prep]\ncommand = ['true']\ninputs = ['Cargo.toml']\n{}",
        targets(&["leaf", "leaf2"], &settings)
    );
    let leaf = leaf_test_running_once(EDIT_MATHLIB);
    let checkout = Checkout::two_leaves(&config, &leaf, LEAF2_ASSERT_3);

    let (doc, exit) = checkout.run(&["leaf", "leaf2"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "{doc}");
    // The shared step ends before both consumers start. `leaf` edits `mathlib` in its own test, so
    // it never stores a pass. `leaf2` runs beside it and may build, test and store its pass before
    // the edit, keyed on the `mathlib` it built; that pass matches no later checkout.
    let why = target(&doc, "leaf")["cache"]["why"].as_str().unwrap();
    assert!(!why.contains("was stored"), "{doc}");
    let (second_doc, second_exit) = checkout.run(&["leaf", "leaf2"]);
    assert_eq!(
        second_exit, 1,
        "follow-up run of leaf2 must rebuild and fail: {second_doc}"
    );
    for name in ["leaf", "leaf2"] {
        let row = target(&second_doc, name);
        assert_eq!(row["status"], "failed", "{second_doc}");
        assert!(row["reused"].is_null(), "{second_doc}");
    }
}

#[test]
fn edit_during_cargo_build_warns_stores_no_pass_and_next_run_fails() {
    let names = ["leaf", "leaf2", "trailer"];
    let config = format!("{ONE_THREAD}{}", targets(&names, DECLARED));
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, LEAF2_ASSERT_3),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
        (
            "trailer",
            "[build-dependencies]\nmathlib = { path = '../mathlib' }\n",
            "#[test]\nfn witness() {}\n",
        ),
    ];
    let build = format!(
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
    );
    let checkout = Checkout::new(&config, &crates, |root| {
        write(root, "trailer/build.rs", &build);
    });
    checkout.assert_not_stored(&names, &checkout.run(&names));
}

#[test]
fn edit_put_back_before_second_target_warns_and_stores_no_pass() {
    let leaf = leaf_test_running_once(
        r#"
        let path = root.join("mathlib/src/lib.rs");
        std::fs::write(&path, "pub fn value() -> i32 { 4 }\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&path, "pub fn value() -> i32 { 3 }\n").unwrap();
        "#,
    );
    let checkout = Checkout::two_leaves(&two_targets(DECLARED), &leaf, LEAF2_ASSERT_3);

    let (doc, exit) = checkout.run(&["leaf", "leaf2"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "must not rebuild mid-run");
    assert_one_stale_warning(&doc, &["leaf2"]);

    // Because leaf2 did not store a pass, the follow-up run of the same selection must run fresh.
    let (second_doc, second_exit) = checkout.run(&["leaf", "leaf2"]);
    assert_eq!(second_exit, 0, "{second_doc}");
    assert!(
        target(&second_doc, "leaf2")["reused"].is_null(),
        "leaf2 must not reuse a pass from a run where mathlib was edited and put back: {second_doc}"
    );
}

#[test]
fn new_file_before_second_target_stores_no_pass_and_next_run_fails() {
    let first = check_edit_is_not_stored(
        &two_targets(DECLARED).replace("lib = true\n", ""),
        |_| {},
        r##"
        let tests = root.join("leaf2/tests");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(tests.join("added.rs"), "#[test]\nfn added_fails() { panic!(\"added\"); }\n").unwrap();
        "##,
    );
    // The file is a new test target, so the check of the target list refuses the pass before the
    // check of the shared build would.
    let why = target(&first, "leaf2")["cache"]["why"].to_string();
    assert!(why.contains("their test targets changed"), "{first}");
}

#[test]
fn deleted_file_before_second_target_warns_stores_no_pass_and_next_run_fails() {
    check_edit_is_not_stored(
        &two_targets(DECLARED),
        |root| {
            write(root, "mathlib/src/lib.rs", "include!(\"val.in\");\n");
            write(root, "mathlib/src/val.in", PASS_3);
        },
        r#"std::fs::remove_file(root.join("mathlib/src/val.in")).unwrap();"#,
    );
}
