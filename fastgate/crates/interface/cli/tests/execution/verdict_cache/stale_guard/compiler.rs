//! Permanent proofs for `rustc -vV` comparison in unit records:
//! - A `RUSTC` wrapper whose underlying compiler changes behind a fixed script path (so Cargo's
//!   `.rustc_info.json` calls units `fresh: true`) is caught by the unit record's `rustc -vV`
//!   check, retried, and never stored as a false pass.
//! - A `RUSTC` wrapper that swaps compilers mid-build and swaps back before the run ends leaves
//!   no trusted unit record and no stored pass, so the next run rebuilds and fails.
//! - A wrapper that moves a link above a source right after the compiler read it leaves no record
//!   either.

use super::{
    FAILING_LIB, PASSING_LIB, commit_workspace, run_leaf, target_entry, workspace, write_crate,
};
use crate::common::Sample;
use crate::execution::verdict_cache::rust::{Project, run_targets};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn real_rustc() -> String {
    let out = Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .expect("rustup which rustc");
    assert!(
        out.status.success(),
        "rustup which rustc failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn write_wrapper(dir: &Path, script: &str) -> PathBuf {
    let path = dir.join("rustc-wrap.sh");
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o700);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[test]
fn rustc_wrapper_changing_compiler_behind_same_script_is_caught_and_converges() {
    let aux = tempfile::tempdir().unwrap();
    let mode_file = aux.path().join("mode");
    fs::write(&mode_file, "good\n").unwrap();
    let rc = real_rustc();
    let wrapper = write_wrapper(
        aux.path(),
        &format!(
            "#!/bin/sh\n\
            mode=$(cat '{mode}')\n\
            if [ \"$1\" = \"-vV\" ]; then\n\
                '{rc}' -vV\n\
                printf 'wrapper-mode: %s\\n' \"$mode\"\n\
                exit 0\n\
            fi\n\
            if [ \"$mode\" = \"good\" ]; then\n\
                exec '{rc}' \"$@\" --cfg good_compiler\n\
            fi\n\
            exec '{rc}' \"$@\"\n",
            mode = mode_file.display(),
            rc = rc
        ),
    );

    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(
        root,
        "mathlib",
        "[lints.rust]\nunexpected_cfgs = 'allow'\n",
        "pub fn value() -> i32 { if cfg!(good_compiler) { 3 } else { 4 } }\n",
    );
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '30s'\ncache-inputs = 'declared'\nenv = {{ RUSTC = '{}' }}\n",
            wrapper.display()
        ),
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1 with mode=good: passes and records compiler = "...wrapper-mode: good".
    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "run 1 should pass under good compiler: {r1}");
    assert!(target_entry(&r1, "leaf").get("stale_build_guard").is_none());

    // Switch underlying compiler mode to `bad` WITHOUT touching the wrapper script's mtime,
    // so Cargo's cached `.rustc_info.json` believes the compiler is unchanged.
    fs::write(&mode_file, "bad\n").unwrap();

    // Run 2 must catch the compiler change via the unit record, rebuild, and fail.
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "swapped compiler behind unchanged wrapper path must fail: {r2}"
    );
    let guard = &target_entry(&r2, "leaf")["stale_build_guard"];
    assert_eq!(guard["retried"], Value::Bool(true), "{r2}");
    assert!(
        guard["files"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "compiler changed")),
        "guard should report compiler changed: {r2}"
    );

    // Run 3 unchanged under `bad`: still fails cleanly with zero guard retries (no thrashing).
    let (rc3, r3) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc3, 1, "{r3}");
    assert!(
        target_entry(&r3, "leaf").get("stale_build_guard").is_none(),
        "repeat run under bad compiler should not thrash: {r3}"
    );
}

#[test]
fn rustc_wrapper_swapping_during_build_and_back_leaves_no_stale_pass() {
    let aux = tempfile::tempdir().unwrap();
    let mode_file = aux.path().join("mode");
    let arm_file = aux.path().join("arm");
    fs::write(&mode_file, "bad\n").unwrap();
    fs::write(&arm_file, "armed\n").unwrap();
    let rc = real_rustc();

    // Starts in `bad`. When a non-cargo caller (fastgate's pre-build probe) asks `-vV` while
    // armed, it reports `bad` then flips the mode to `good` so Cargo compiles with `good`.
    let wrapper = write_wrapper(
        aux.path(),
        &format!(
            "#!/bin/sh\n\
            mode=$(cat '{mode}')\n\
            if [ \"$1\" = \"-vV\" ]; then\n\
                '{rc}' -vV\n\
                printf 'wrapper-mode: %s\\n' \"$mode\"\n\
                if [ -e '{arm}' ] && ! grep -qx cargo /proc/$PPID/comm 2>/dev/null; then\n\
                    rm -f '{arm}'\n\
                    printf 'good\\n' > '{mode}'\n\
                fi\n\
                exit 0\n\
            fi\n\
            if [ \"$mode\" = \"good\" ]; then\n\
                exec '{rc}' \"$@\" --cfg good_compiler\n\
            fi\n\
            exec '{rc}' \"$@\"\n",
            mode = mode_file.display(),
            arm = arm_file.display(),
            rc = rc
        ),
    );

    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(
        root,
        "mathlib",
        "[lints.rust]\nunexpected_cfgs = 'allow'\n",
        "pub fn value() -> i32 { if cfg!(good_compiler) { 3 } else { 4 } }\n",
    );
    // Test flips mode back to `bad` before the run finishes (simulating A -> B -> A swap).
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        &format!(
            "#[test] fn witness() {{\n\
                assert_eq!(mathlib::value(), 3);\n\
                std::fs::write({:?}, \"bad\\n\").unwrap();\n\
            }}\n",
            mode_file.to_str().unwrap()
        ),
    );
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '30s'\ncache-inputs = 'declared'\nenv = {{ RUSTC = '{}' }}\n",
            wrapper.display()
        ),
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1: Cargo built with `good` while fastgate saw `bad`, then test flipped back to `bad`.
    // Must store no pass and must not record `bad` onto `good`'s compiled units.
    let (rc1, r1) = run_targets(&project, &["--why"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "run 1 built with good: {r1}");

    // Run 2 (mode is back to `bad`): Cargo's `.rustc_info.json` still has `good` and calls units
    // fresh, so the guard must rebuild them under `bad` and fail (never reusing a stale pass).
    let (rc2, r2) = run_targets(&project, &["--why"], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "run 2 after A->B->A compiler swap must rebuild and fail: {r2}"
    );
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

/// A source read through two links keeps every timestamp when the inner link moves to another
/// folder, so only that link shows that the compiler read something else.
#[test]
fn link_above_a_source_moved_right_after_its_compilation_is_not_recorded() {
    let project = workspace();
    let root = project.sample.dir.path();
    for (folder, source) in [("one", PASSING_LIB), ("two", FAILING_LIB)] {
        fs::create_dir_all(root.join("values").join(folder)).unwrap();
        fs::write(root.join("values").join(folder).join("lib.rs"), source).unwrap();
    }
    symlink("one", root.join("values/current")).unwrap();
    fs::remove_dir_all(root.join("mathlib/src")).unwrap();
    symlink("../values/current", root.join("mathlib/src")).unwrap();
    commit_workspace(root);

    let aux = tempfile::tempdir().unwrap();
    let wrapper = write_wrapper(
        aux.path(),
        &format!(
            "#!/bin/sh\n\
            \"$@\" || exit\n\
            case \"$*\" in *'--crate-name mathlib '*)\n\
                ln -sfn two '{}'\n\
            esac\n",
            root.join("values/current").display()
        ),
    );
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        format!("[build]\nrustc-wrapper = '{}'\n", wrapper.display()),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(2100));

    let (first, report) = run_leaf(&project);
    assert_eq!(first, 0, "the compiler read 3: {report}");
    for attempt in ["second", "third"] {
        let (code, report) = run_leaf(&project);
        assert_eq!(code, 1, "{attempt}: the link leads to 4 now: {report}");
    }
}
