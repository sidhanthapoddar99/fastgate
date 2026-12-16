//! Permanent proofs for stale-artifact attacks: `cp -r` target backup, `mv` directory swap,
//! `rsync -a` checkout restore, `cp -a` checkout copy with `CARGO_MANIFEST_DIR` fixture, shared
//! `CARGO_TARGET_DIR` across worktrees/moved checkouts, `fastgate.toml` `target-dir` +
//! `.cargo/config.toml` `build.build-dir`, failed builds recording compiled dependencies, and an
//! old-time copy between two targets of one serial run.

use super::{
    FAILING_LIB, PASSING_LIB, TARGETS, commit_workspace, plain_cargo_test, run_at_dir, workspace,
    write_with_restored_mtime,
};
use crate::common::cargo::{write_crate, write_workspace};
use crate::common::{self, Sample, target, write};
use crate::execution::verdict_cache::rust::run_targets;
use serde_json::Value;
use std::fs;
use std::process::Command;

#[test]
fn cp_r_target_backup_restored_after_edit_is_caught() {
    let project = workspace();
    let root = project.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    let bak = tempfile::tempdir().unwrap();
    assert!(
        Command::new("cp")
            .args(["-r", "target"])
            .arg(bak.path().join("target"))
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(root.join("mathlib/src/lib.rs"), FAILING_LIB).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::remove_dir_all(root.join("target")).unwrap();
    assert!(
        Command::new("cp")
            .args(["-r"])
            .arg(bak.path().join("target"))
            .arg(root.join("target"))
            .status()
            .unwrap()
            .success()
    );

    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "cp -r target restore must fail: {r2}");
    assert_eq!(
        target(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn folder_moved_into_place_after_plain_cargo_is_caught() {
    let project = workspace();
    let root = project.dir.path();
    // Use the project's Cargo profile so plain `cargo test` shares the exact same unit hash as
    // `fastgate run` (otherwise fastgate's default `debug = 0` uses a distinct unit hash).
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!("[rust.test.profile]\ndebug = \"project\"\n{TARGETS}"),
    )
    .unwrap();
    commit_workspace(root);

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    let staging = tempfile::tempdir().unwrap();
    assert!(
        Command::new("cp")
            .args(["-r", "mathlib/src"])
            .arg(staging.path().join("bak"))
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    fs::write(staging.path().join("bak/lib.rs"), FAILING_LIB).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    // Plain cargo builds against a newer passing lib.rs, then mv swaps the older failing folder in.
    fs::write(root.join("mathlib/src/lib.rs"), PASSING_LIB).unwrap();
    plain_cargo_test(root, &["-p", "leaf"], &[]);

    fs::rename(root.join("mathlib/src"), staging.path().join("cur")).unwrap();
    fs::rename(staging.path().join("bak"), root.join("mathlib/src")).unwrap();

    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "mv-swapped older folder must fail: {r2}");
    assert_eq!(
        target(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn restored_checkout_with_rsync_a_is_caught() {
    let project = workspace();
    let root = project.dir.path();
    let snap = tempfile::tempdir().unwrap();

    // Seed failing snapshot with an older timestamp (> 1s so rsync -a does not skip same-second files).
    fs::write(root.join("mathlib/src/lib.rs"), FAILING_LIB).unwrap();
    assert!(
        Command::new("touch")
            .args(["-d", "-10 seconds"])
            .arg(root.join("mathlib/src/lib.rs"))
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("rsync")
            .args(["-a", "--delete"])
            .arg(format!("{}/", root.display()))
            .arg(format!("{}/", snap.path().display()))
            .status()
            .unwrap()
            .success()
    );
    fs::write(root.join("mathlib/src/lib.rs"), PASSING_LIB).unwrap();

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Restore the older failing checkout via rsync -a (preserving target).
    assert!(
        Command::new("rsync")
            .args(["-a", "--exclude=/target"])
            .arg(format!("{}/", snap.path().display()))
            .arg(format!("{}/", root.display()))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        fs::read_to_string(root.join("mathlib/src/lib.rs")).unwrap(),
        FAILING_LIB
    );

    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "rsync -a checkout restore must fail: {r2}");
    assert_eq!(
        target(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn copied_checkout_with_cargo_manifest_dir_fixture_rebuilds_and_fails() {
    let project = Sample::new();
    let root = project.dir.path();
    crate::common::write_project(root.join("fastgate.toml"), TARGETS).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> String { std::fs::read_to_string(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/data.txt\")).unwrap().trim().to_owned() }\n",
    );
    fs::write(root.join("mathlib/data.txt"), "3\n").unwrap();
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), \"3\"); }\n",
    );
    commit_workspace(root);

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Copy the entire checkout including target, then change data.txt in the copy.
    let copy_parent = tempfile::tempdir().unwrap();
    let copy_root = copy_parent.path().join("copy");
    assert!(
        Command::new("cp")
            .args(["-a"])
            .arg(root)
            .arg(&copy_root)
            .status()
            .unwrap()
            .success()
    );
    fs::write(copy_root.join("mathlib/data.txt"), "4\n").unwrap();

    let copy_home = copy_parent.path().join("home");
    let (rc2, r2) = run_at_dir(&copy_root, &copy_home, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "copied checkout must rebuild because package root changed (CARGO_MANIFEST_DIR): {r2}"
    );
    assert_eq!(
        target(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn two_worktrees_on_one_cargo_target_dir_and_moved_checkout_are_caught() {
    let project = workspace();
    let root = project.dir.path();
    let shared_parent = tempfile::tempdir().unwrap();
    let shared_target = shared_parent.path().join("shared-target");
    let wt2 = shared_parent.path().join("wt2");
    common::git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            wt2.to_str().unwrap(),
            "-b",
            "other",
        ],
    );
    fs::write(wt2.join("mathlib/src/lib.rs"), FAILING_LIB).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    let env = [("CARGO_TARGET_DIR", shared_target.to_str().unwrap())];
    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &env);
    assert_eq!(rc1, 0, "{r1}");

    // Second worktree has older failing source against the same shared CARGO_TARGET_DIR.
    let wt2_home = shared_parent.path().join("home-wt2");
    let (rc2, r2) = run_at_dir(&wt2, &wt2_home, &[], &["leaf"], &env);
    assert_eq!(rc2, 1, "second worktree on shared target must fail: {r2}");
    assert_eq!(
        target(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // Deleting the guard state folder before returning to the original worktree still rebuilds.
    fs::remove_dir_all(shared_target.join(".fastgate-build-guard")).unwrap();
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc3, 0, "{r3}");
    assert_eq!(
        target(&r3, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}

#[test]
fn build_folder_set_in_fastgate_toml_and_cargo_config_build_dir_is_guarded() {
    let project = Sample::new();
    let root = project.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!("{TARGETS}target-dir = 'target/fg'\n"),
    )
    .unwrap();
    write(
        root,
        ".cargo/config.toml",
        "[build]\nbuild-dir = 'target/bd'\n",
    );
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    let crates = [
        ("mathlib", "", PASSING_LIB),
        (
            "leaf",
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
        ),
    ];
    write_workspace(root, &crates);
    commit_workspace(root);

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit with target-dir + build.build-dir must fail: {r2}"
    );
    assert_eq!(
        target(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn failed_build_still_records_compiled_dependency_so_mv_swap_is_caught() {
    let project = workspace();
    let root = project.dir.path();

    let bak = tempfile::tempdir().unwrap();
    assert!(
        Command::new("cp")
            .args(["-r", "mathlib/src"])
            .arg(bak.path().join("bak"))
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
    fs::write(bak.path().join("bak/lib.rs"), FAILING_LIB).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Touch mathlib so it compiles, and break leaf so the Cargo call fails.
    fs::write(root.join("mathlib/src/lib.rs"), PASSING_LIB).unwrap();
    let orig_leaf = fs::read_to_string(root.join("leaf/src/lib.rs")).unwrap();
    fs::write(
        root.join("leaf/src/lib.rs"),
        format!("{orig_leaf}fn broken( {{\n"),
    )
    .unwrap();
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "broken leaf build must fail: {r2}");

    // Restore leaf and mv-swap the older failing mathlib/src in.
    fs::write(root.join("leaf/src/lib.rs"), orig_leaf).unwrap();
    fs::rename(root.join("mathlib/src"), bak.path().join("cur")).unwrap();
    fs::rename(bak.path().join("bak"), root.join("mathlib/src")).unwrap();

    let (rc3, r3) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc3, 1,
        "compiled dependency from failed build must catch subsequent mv-swap: {r3}"
    );
    assert_eq!(
        target(&r3, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}

/// Targets that share external resources run one after another in one process. A target between
/// two others copies an edit in with its old time, so Cargo still calls `mathlib` fresh for the
/// third. The third must see the edit, as its key does, and never pass on the old build.
#[test]
fn an_old_time_edit_between_two_serial_targets_reaches_the_later_one() {
    let project = Sample::new();
    let root = project.dir.path();
    let test = "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n";
    let uses_mathlib = "[dependencies]\nmathlib = { path = '../mathlib' }\n";
    let crates = [
        ("mathlib", "", PASSING_LIB),
        ("leaf", uses_mathlib, test),
        ("leaf2", uses_mathlib, test),
    ];
    write_workspace(root, &crates);
    // Older than every build, so a copy that keeps its time leaves `mathlib` fresh to Cargo.
    write(root, "failing.rs", FAILING_LIB);
    let rust = |name: &str, package: &str| {
        format!("[target.{name}]\nrunner = 'rust'\npackages = ['{package}']\nlib = true\n")
    };
    // A variable of its own keeps the later target out of the earlier one's build.
    let config = format!(
        "{}{}env = {{ APART = '1' }}\n[target.b-swap]\nrunner = 'command'\ncommand = ['cp', \
         '-p', 'failing.rs', 'mathlib/src/lib.rs']\n\n[external.serial]\nroot = 'outside'\n\
         targets = ['b-swap']\n",
        rust("a-leaf", "leaf"),
        rust("c-leaf2", "leaf2"),
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    write(root, ".gitignore", "/target\n/outside\n");
    fs::create_dir(root.join("outside")).unwrap();
    commit_workspace(root);
    // Past the guard's quiet window, so a file it saw before the run counts as settled.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let targets = ["a-leaf", "b-swap", "c-leaf2"];
    let (code, report) = run_targets(&project, &["--no-fail-fast"], &targets, &[]);
    // The first target passing shows that it ran before the copy.
    assert_eq!(target(&report, "a-leaf")["status"], "passed", "{report:#}");
    assert_eq!(target(&report, "b-swap")["status"], "passed", "{report:#}");
    assert_eq!(target(&report, "c-leaf2")["status"], "failed", "{report:#}");
    assert_eq!(code, 1, "{report:#}");
    let (_, again) = run_targets(&project, &["--no-fail-fast"], &targets, &[]);
    let state = &target(&again, "c-leaf2")["cache"]["state"];
    assert_ne!(state, "reused", "{again:#}");
}

/// A wrapper named by a bare name behind a relative PATH entry is found from each folder Cargo
/// starts it in: the target's own folder for Cargo's question, the workspace's for each compile. An
/// edit to the copy that compiles must still rebuild, though the copy found from the target's
/// folder did not change.
#[test]
fn an_edited_wrapper_behind_a_relative_path_entry_rebuilds() {
    let project = Sample::new();
    let root = project.dir.path();
    let test = "#[test]\nfn witness() { assert!(!cfg!(fg_wrapped)); }\n";
    let uses_mathlib = "[dependencies]\nmathlib = { path = '../mathlib' }\n";
    write_workspace(
        root,
        &[("mathlib", "", PASSING_LIB), ("leaf", uses_mathlib, test)],
    );
    let plain = "#!/bin/sh\nexec \"$@\"\n";
    for folder in ["bin", "leaf/bin"] {
        fs::create_dir_all(root.join(folder)).unwrap();
        common::write_script(&root.join(folder).join("wrap"), plain);
    }
    let search = format!("bin:{}", std::env::var("PATH").unwrap());
    let config = format!(
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\ncwd = 'leaf'\n\
         env = {{ RUSTC_WRAPPER = 'wrap', PATH = {search:?} }}\n"
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    write(root, ".gitignore", "/target\n");
    commit_workspace(root);
    let (code, report) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(code, 0, "{report:#}");
    // The copy each compile starts now marks what it builds.
    let marking = "#!/bin/sh\nexec \"$@\" --cfg fg_wrapped\n";
    common::write_script(&root.join("bin/wrap"), marking);
    let (code, report) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(code, 1, "the old build ran: {report:#}");
}
