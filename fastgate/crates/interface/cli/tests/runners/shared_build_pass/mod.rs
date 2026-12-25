//! Checks of one run that share a Cargo build, and what each may store of its pass.

mod before_build;
mod behind_step;
mod cold_build;
mod edges;
mod guards;
mod kept_passes;
mod new_machine;
mod review_cases;
mod stale;

use super::rust_group::{calls, logged, recording};
use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, code, commit, document, fixture, stderr, stdout, target, write};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) const PASS_3: &str = "pub fn value() -> i32 { 3 }\n";
pub(super) const FAIL_4: &str = "pub fn value() -> i32 { 4 }\n";
pub(super) const LEAF2_ASSERT_3: &str =
    "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n";
pub(super) const WARNING_CODE: &str = "FG6034";

/// The checks of [`Checkout::two_leaves`].
pub(super) const LEAVES: [&str; 2] = ["rust.leaf", "rust.leaf2"];
/// The end of the manifest of a crate that uses `mathlib`.
pub(super) const USES_MATHLIB: &str = "[dependencies]\nmathlib = { path = '../mathlib' }\n";

/// The usual setting of a target behind a step.
pub(super) const DECLARED: &str = "cache-inputs = 'declared'\n";

/// A group for the library of each of the crates `names`, with these `keys` behind a comma.
pub(super) fn groups(names: &[&str], keys: &str) -> String {
    let group = |name| format!("{name}: {{ packages: [{name}], programs: [lib]{keys} }}\n");
    names.iter().map(group).collect()
}

/// A target for the library of each of the crates `names`, with `settings`, for the tests of a step.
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
    /// A workspace of `crates`, as [`write_workspace`] takes them, with these groups of tests.
    /// `prepare` adds to it before the commit.
    pub(super) fn new(
        groups: &str,
        crates: &[(&str, &str, &str)],
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let sample = Sample::new();
        sample.config(&[("boundaries/rust.yaml", &boundary(groups))]);
        Self::of(sample, crates, prepare)
    }

    /// The same with a `config` that has a `[step]`.
    pub(super) fn stepped(
        config: &str,
        crates: &[(&str, &str, &str)],
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let sample = Sample::new();
        sample.write("fastgate.toml", &crate::common::bounded(config));
        Self::of(sample, crates, prepare)
    }

    fn of(sample: Sample, crates: &[(&str, &str, &str)], prepare: impl FnOnce(&Path)) -> Self {
        let root = sample.dir.path().to_owned();
        write(&root, ".gitignore", "/target\n");
        write_workspace(&root, crates);
        prepare(&root);
        generate_lockfile(&root);
        commit(&root, "shared-build-pass fixture");
        Self::at(sample, root)
    }

    /// The checks [`LEAVES`], with these library sources and `keys`, and the `mathlib` they use.
    pub(super) fn two_leaves(keys: &str, leaf: &str, leaf2: &str) -> Self {
        Self::new(&two_groups(keys), &two_crates(leaf, leaf2), |_| {})
    }

    /// The same checkout, whose runs have one thread.
    pub(super) fn one_thread(self) -> Self {
        self.sample.machine("cpu=1");
        self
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
        // The project may lie below the sample's folder.
        let home = self.sample.home.path().join("fastgate");
        let mut cmd = fixture::command_in(&self.dir, &home, &self.sample.runtime());
        cmd.env("PATH", &self.path)
            .arg("run")
            .args(words)
            .arg("--no-fail-fast");
        cmd
    }

    /// Runs `fastgate run` with `words`, its checks and any flags.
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
    /// 3. The first run stores no pass for `leaf2` and says so: in the check's own note when the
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
            target(first_doc, "rust.leaf2")["status"],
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
            target(&second_doc, "rust.leaf2")["status"],
            "passed",
            "leaf2 must not pass on follow-up run (not reuse a false pass): {second_doc}"
        );
        assert!(
            target(&second_doc, "rust.leaf2")["reused"].is_null(),
            "leaf2 must not reuse a stored pass: {second_doc}"
        );
        let builds = self.builds();
        assert!(
            builds.len() >= 2,
            "follow-up run must call Cargo to rebuild: {builds:?}"
        );
        let note = target(first_doc, "rust.leaf2")["cache"]["why"]
            .as_str()
            .unwrap_or_default();
        assert!(
            !note.contains("a verified pass was stored"),
            "leaf2 must not store a pass: {first_doc}"
        );
        if !note.contains("changed during the command") {
            assert_one_stale_warning(first_doc, &["rust.leaf2"]);
        }
    }
}

/// The groups behind [`LEAVES`].
pub(super) fn two_groups(keys: &str) -> String {
    groups(&["leaf", "leaf2"], keys)
}

/// The crates `leaf` and `leaf2`, and the `mathlib` they use.
pub(super) fn two_crates<'a>(leaf: &'a str, leaf2: &'a str) -> [(&'a str, &'a str, &'a str); 3] {
    [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, leaf),
        ("leaf2", USES_MATHLIB, leaf2),
    ]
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
            "warning must name the check `{name}`: {warning}"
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
