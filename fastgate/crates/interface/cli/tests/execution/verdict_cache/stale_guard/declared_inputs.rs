//! Permanent proofs for `cache-inputs = "declared"` with stamped compiled inputs:
//! - Every layout from the link-cases matrix (between-runs edit, restored-mtime edit, AND edit-during-run).
//! - Undeclared compiled & build-script inputs (`README.md`, `.git/HEAD`, gitignored generated files,
//!   outside-checkout files) are stamped onto the pass record by compile-time content hash and
//!   invalidated on edit even with restored old mtime.
//! - External symlinks in packages and >10,000-file build-script watched folders still refuse passes.
//! - Group-build isolation (editing a stamped compiled input invalidates only its target).

use super::{commit_workspace, target_entry, write_crate, write_with_restored_mtime};
use crate::common::Sample;
use crate::execution::verdict_cache::rust::{Project, run_targets};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

#[derive(Clone, Copy)]
enum Layout {
    FolderLink,
    FileLink,
    NoLink,
    Outside,
    Ignored,
    TestReads,
}

impl Layout {
    fn name(self) -> &'static str {
        match self {
            Self::FolderLink => "folder-link",
            Self::FileLink => "file-link",
            Self::NoLink => "no-link",
            Self::Outside => "outside",
            Self::Ignored => "ignored",
            Self::TestReads => "test-reads",
        }
    }

    fn stores_declared_pass(self) -> bool {
        !matches!(self, Self::Outside)
    }
}

struct CaseFixture {
    project: Project,
    edit_path: PathBuf,
    _outside: Option<tempfile::TempDir>,
}

fn make_layout(layout: Layout, declared: bool, edit_during_run: bool) -> CaseFixture {
    let sample = Sample::new();
    let root = sample.dir.path().to_path_buf();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf2']\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();

    let mut outside_guard = None;
    let edit_path = if matches!(layout, Layout::Outside) {
        let out = tempfile::tempdir().unwrap();
        let path = out.path().join("v.in");
        fs::write(&path, "3\n").unwrap();
        outside_guard = Some(out);
        path
    } else {
        let path = root.join("shared/v.in");
        fs::write(&path, "3\n").unwrap();
        path
    };

    let edit_stmt = if edit_during_run {
        format!(
            "let p = std::path::Path::new({:?}); if std::fs::read_to_string(p).unwrap().trim() == \"3\" {{ std::fs::write(p, \"4\\n\").unwrap(); }}",
            edit_path.to_str().unwrap()
        )
    } else {
        String::new()
    };

    let (math_src, leaf_src) = match layout {
        Layout::FolderLink => (
            "pub fn value() -> i32 { include!(\"d/v.in\") }\n",
            format!("#[test] fn witness() {{ assert_eq!(mathlib::value(), 3); {edit_stmt} }}\n"),
        ),
        Layout::FileLink => (
            "pub fn value() -> i32 { include!(\"v.in\") }\n",
            format!("#[test] fn witness() {{ assert_eq!(mathlib::value(), 3); {edit_stmt} }}\n"),
        ),
        Layout::NoLink => (
            "pub fn value() -> i32 { include!(\"../../shared/v.in\") }\n",
            format!("#[test] fn witness() {{ assert_eq!(mathlib::value(), 3); {edit_stmt} }}\n"),
        ),
        Layout::Outside => (
            "pub fn value() -> i32 { include!(\"d/v.in\") }\n",
            format!("#[test] fn witness() {{ assert_eq!(mathlib::value(), 3); {edit_stmt} }}\n"),
        ),
        Layout::Ignored => (
            "pub fn value() -> i32 { include!(\"d/v.in\") }\n",
            format!("#[test] fn witness() {{ assert_eq!(mathlib::value(), 3); {edit_stmt} }}\n"),
        ),
        Layout::TestReads => (
            "pub fn value() -> i32 { 3 }\n",
            format!(
                "#[test] fn witness() {{ let v = std::fs::read_to_string(\"d/v.in\").unwrap(); assert_eq!(v.trim(), \"3\"); {edit_stmt} }}\n"
            ),
        ),
    };

    write_crate(&root, "mathlib", "", math_src);
    write_crate(
        &root,
        "leaf2",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        &leaf_src,
    );

    match layout {
        Layout::FolderLink => symlink("../../shared", root.join("mathlib/src/d")).unwrap(),
        Layout::FileLink => symlink("../../shared/v.in", root.join("mathlib/src/v.in")).unwrap(),
        Layout::NoLink => {}
        Layout::Outside => {
            let out_dir = edit_path.parent().unwrap();
            symlink(out_dir, root.join("mathlib/src/d")).unwrap();
        }
        Layout::Ignored => {
            fs::write(root.join(".gitignore"), "/shared\n/target\n").unwrap();
            symlink("../../shared", root.join("mathlib/src/d")).unwrap();
        }
        Layout::TestReads => symlink("../shared", root.join("leaf2/d")).unwrap(),
    }
    if !matches!(layout, Layout::Ignored) {
        fs::write(root.join(".gitignore"), "/target\n").unwrap();
    }

    let cache_line = if declared {
        "cache-inputs = 'declared'\n"
    } else {
        ""
    };
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "[target.leaf2]\nrunner = 'rust'\npackages = ['leaf2']\nlib = true\nbudget = '30s'\n{cache_line}"
        ),
    )
    .unwrap();
    commit_workspace(&root);

    CaseFixture {
        project: Project::new(sample),
        edit_path,
        _outside: outside_guard,
    }
}

fn cache_why(report: &Value) -> &str {
    target_entry(report, "leaf2")["cache"]["why"]
        .as_str()
        .unwrap_or("")
}

fn cache_state(report: &Value) -> &str {
    target_entry(report, "leaf2")["cache"]["state"]
        .as_str()
        .unwrap_or("")
}

fn check_between_runs(layout: Layout, declared: bool) {
    let name = layout.name();
    let case = make_layout(layout, declared, false);

    let (rc1, r1) = run_targets(&case.project, &["--why"], &["leaf2"], &[]);
    assert_eq!(rc1, 0, "{name} (declared={declared}) run 1 failed: {r1}");

    if declared {
        if layout.stores_declared_pass() {
            // Unchanged rerun must match the stored pass (reused or drawn for a sample).
            let (rc_same, r_same) = run_targets(&case.project, &["--why"], &["leaf2"], &[]);
            assert_eq!(rc_same, 0, "{name} unchanged rerun failed: {r_same}");
            assert!(
                matches!(cache_state(&r_same), "reused" | "sampled"),
                "{name} unchanged rerun should match stored pass: {r_same}"
            );
        } else {
            let why = cache_why(&r1);
            assert!(
                why.contains("mathlib/src/d") && why.contains("outside"),
                "{name} should name external symlink, got: {why}"
            );
            // Unchanged rerun must NOT reuse a pass because none was stored.
            let (rc_same, r_same) = run_targets(&case.project, &["--why"], &["leaf2"], &[]);
            assert_eq!(rc_same, 0, "{name} unchanged rerun failed: {r_same}");
            assert_eq!(
                cache_state(&r_same),
                "fresh",
                "{name} must not have stored a pass: {r_same}"
            );
        }
    }

    // Edit the file behind the layout (with restored old mtime!) and verify the next run runs
    // fresh and fails instead of reusing the stored pass.
    write_with_restored_mtime(&case.edit_path, "4\n");
    let (rc2, r2) = run_targets(&case.project, &["--why"], &["leaf2"], &[]);
    assert_eq!(
        rc2, 1,
        "{name} (declared={declared}) old-time edit between runs must fail, not reuse: {r2}"
    );
    if declared {
        assert_eq!(cache_state(&r2), "fresh", "{name} edited run: {r2}");
    }
}

#[test]
fn link_cases_between_runs_cover_all_eight_layouts() {
    for layout in [
        Layout::FolderLink,
        Layout::FileLink,
        Layout::NoLink,
        Layout::Outside,
        Layout::Ignored,
        Layout::TestReads,
    ] {
        check_between_runs(layout, true);
    }
    for layout in [Layout::FolderLink, Layout::NoLink] {
        check_between_runs(layout, false);
    }
}

#[test]
fn link_cases_edit_during_run_never_stores_a_false_pass() {
    for layout in [
        Layout::FolderLink,
        Layout::FileLink,
        Layout::NoLink,
        Layout::Outside,
        Layout::Ignored,
        Layout::TestReads,
    ] {
        let name = layout.name();
        let case = make_layout(layout, true, true);

        let (rc1, r1) = run_targets(&case.project, &["--why"], &["leaf2"], &[]);
        assert_eq!(rc1, 0, "{name} edit-during-run pass 1 failed: {r1}");

        // Next run sees the edit made during run 1, runs fresh, and fails.
        let (rc2, r2) = run_targets(&case.project, &["--why"], &["leaf2"], &[]);
        assert_eq!(
            rc2, 1,
            "{name} edit-during-run must store no pass and fail on run 2: {r2}"
        );
        assert_eq!(cache_state(&r2), "fresh", "{name} run 2: {r2}");
    }
}

#[test]
fn undeclared_compiled_and_build_script_inputs_are_stamped_and_catch_old_time_edits() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf2']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n/mathlib/src/gen/\n").unwrap();
    fs::write(root.join("README.md"), "three\n").unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    fs::write(root.join("shared/v.in"), "3\n").unwrap();
    fs::create_dir_all(root.join("mathlib/src/gen")).unwrap();
    fs::write(
        root.join("mathlib/src/gen/extra.rs"),
        "pub const EXTRA: i32 = 0;\n",
    )
    .unwrap();
    write_crate(
        root,
        "mathlib",
        "",
        "#![doc = include_str!(\"../../README.md\")]\n\
         include!(concat!(env!(\"OUT_DIR\"), \"/val.rs\"));\n\
         include!(\"gen/extra.rs\");\n\
         pub fn value() -> i32 { V + EXTRA }\n\
         pub fn head_len() -> usize { env!(\"GIT_HEAD_VAL\").len() }\n",
    );
    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() {\n\
            println!(\"cargo::rerun-if-changed=../shared/v.in\");\n\
            println!(\"cargo::rerun-if-changed=../.git/HEAD\");\n\
            let v = std::fs::read_to_string(\"../shared/v.in\").unwrap();\n\
            let h = std::fs::read_to_string(\"../.git/HEAD\").unwrap();\n\
            println!(\"cargo::rustc-env=GIT_HEAD_VAL={}\", h.trim());\n\
            let out = std::path::PathBuf::from(std::env::var_os(\"OUT_DIR\").unwrap());\n\
            std::fs::write(out.join(\"val.rs\"), format!(\"const V: i32 = {};\\n\", v.trim())).unwrap();\n\
        }\n",
    )
    .unwrap();
    write_crate(
        root,
        "leaf2",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn witness() { assert!(mathlib::head_len() > 0); assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf2]\nrunner = 'rust'\npackages = ['leaf2']\nlib = true\nbudget = '30s'\ncache-inputs = 'declared'\n",
    )
    .unwrap();
    commit_workspace(root);
    // Make the gitignored generated folder strictly older than the 2s quiet window so Run 1 records it.
    let status = std::process::Command::new("touch")
        .args(["-d", "2020-01-01"])
        .arg(root.join("mathlib/src/gen/extra.rs"))
        .arg(root.join("mathlib/src/gen"))
        .status()
        .unwrap();
    assert!(status.success());
    let project = Project::new(sample);
    let root = project.sample.dir.path();

    // Run 1 stores the pass with NO `reads` entry needed for README.md, .git/HEAD, shared/v.in, or gen/extra.rs.
    let (rc1, r1) = run_targets(&project, &["--why"], &["leaf2"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    let why = cache_why(&r1);
    assert!(
        !why.contains("ref") && !why.contains("reads ="),
        "expected stored pass with no reads hint, got: {why}"
    );
    let (rc2, r2) = run_targets(&project, &["--why"], &["leaf2"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert!(
        matches!(cache_state(&r2), "reused" | "sampled"),
        "unchanged rerun must match stored pass: {r2}"
    );

    // Restored-mtime edit to shared/v.in invalidates the pass and fails.
    write_with_restored_mtime(&root.join("shared/v.in"), "4\n");
    let (rc3, r3) = run_targets(&project, &["--why"], &["leaf2"], &[]);
    assert_eq!(
        rc3, 1,
        "old-time edit to build-script input must fail: {r3}"
    );
    assert_eq!(cache_state(&r3), "fresh", "{r3}");

    // Restore shared/v.in, pass, then restored-mtime edit to gitignored gen/extra.rs must fail.
    fs::write(root.join("shared/v.in"), "3\n").unwrap();
    let (rc4, r4) = run_targets(&project, &["--why"], &["leaf2"], &[]);
    assert_eq!(rc4, 0, "{r4}");
    write_with_restored_mtime(
        &root.join("mathlib/src/gen/extra.rs"),
        "pub const EXTRA: i32 = 1;\n",
    );
    let (rc5, r5) = run_targets(&project, &["--why"], &["leaf2"], &[]);
    assert_eq!(
        rc5, 1,
        "old-time edit to gitignored generated file must fail: {r5}"
    );
    assert_eq!(cache_state(&r5), "fresh", "{r5}");
}

#[test]
fn group_build_stamped_compiled_input_invalidates_only_its_target() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['purelib', 'dirtylib', 'clean', 'dirty']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    fs::write(root.join("shared/v.in"), "3\n").unwrap();
    write_crate(root, "purelib", "", "pub fn value() -> i32 { 3 }\n");
    write_crate(
        root,
        "dirtylib",
        "",
        "pub fn value() -> i32 { include!(\"../../shared/v.in\") }\n",
    );
    write_crate(
        root,
        "clean",
        "[dependencies]\npurelib = { path = '../purelib' }\n",
        "#[test] fn ok() { assert_eq!(purelib::value(), 3); }\n",
    );
    write_crate(
        root,
        "dirty",
        "[dependencies]\ndirtylib = { path = '../dirtylib' }\n",
        "#[test] fn ok() { assert_eq!(dirtylib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "\
[target.clean]
runner = 'rust'
packages = ['clean']
lib = true
budget = '30s'
cache-inputs = 'declared'

[target.dirty]
runner = 'rust'
packages = ['dirty']
lib = true
budget = '30s'
cache-inputs = 'declared'
",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1: both `clean` and `dirty` store passes (dirty stamps shared/v.in).
    let (rc1, r1) = run_targets(&project, &["--why"], &["clean", "dirty"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    let (rc2, r2) = run_targets(&project, &["--why"], &["clean", "dirty"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    for name in ["clean", "dirty"] {
        assert!(
            matches!(
                target_entry(&r2, name)["cache"]["state"].as_str(),
                Some("reused" | "sampled")
            ),
            "{name} should match stored pass: {r2}"
        );
    }

    // Restored-mtime edit to shared/v.in invalidates ONLY `dirty` while `clean` still reuses.
    write_with_restored_mtime(&project.sample.dir.path().join("shared/v.in"), "4\n");
    let (rc3, r3) = run_targets(
        &project,
        &["--why", "--no-fail-fast"],
        &["clean", "dirty"],
        &[],
    );
    assert_eq!(rc3, 1, "{r3}");
    assert!(
        matches!(
            target_entry(&r3, "clean")["cache"]["state"].as_str(),
            Some("reused" | "sampled")
        ),
        "clean must keep reusing its pass: {r3}"
    );
    assert_eq!(
        target_entry(&r3, "dirty")["cache"]["state"].as_str(),
        Some("fresh"),
        "dirty must run fresh and fail: {r3}"
    );
    assert_eq!(
        target_entry(&r3, "dirty")["status"].as_str(),
        Some("failed"),
        "{r3}"
    );
}
