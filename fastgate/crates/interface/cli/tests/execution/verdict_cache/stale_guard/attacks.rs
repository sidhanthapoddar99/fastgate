//! Permanent proofs for stale-artifact attacks: `cp -r` target backup, `mv` directory swap,
//! `rsync -a` checkout restore, `cp -a` checkout copy with `CARGO_MANIFEST_DIR` fixture, shared
//! `CARGO_TARGET_DIR` across worktrees/moved checkouts, `fastgate.toml` `target-dir` +
//! `.cargo/config.toml` `build.build-dir`, and failed builds recording compiled dependencies.

use super::{
    FAILING_LIB, PASSING_LIB, TARGETS, commit_workspace, plain_cargo_test, run_at_dir,
    target_entry, workspace, write_crate, write_with_restored_mtime,
};
use crate::common::{self, Sample};
use crate::execution::verdict_cache::rust::{Project, run_targets};
use serde_json::Value;
use std::fs;
use std::process::Command;

#[test]
fn cp_r_target_backup_restored_after_edit_is_caught() {
    let project = workspace();
    let root = project.sample.dir.path();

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
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn folder_moved_into_place_after_plain_cargo_is_caught() {
    let project = workspace();
    let root = project.sample.dir.path();
    // Use the project's Cargo profile so plain `cargo test` shares the exact same unit hash as
    // `fastgate run` (otherwise fastgate's default `debug = 0` uses a distinct unit hash).
    fs::write(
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
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn restored_checkout_with_rsync_a_is_caught() {
    let project = workspace();
    let root = project.sample.dir.path();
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
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn copied_checkout_with_cargo_manifest_dir_fixture_rebuilds_and_fails() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), TARGETS).unwrap();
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
    let project = Project::new(sample);
    let root = project.sample.dir.path();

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
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn two_worktrees_on_one_cargo_target_dir_and_moved_checkout_are_caught() {
    let project = workspace();
    let root = project.sample.dir.path();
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
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // Deleting the guard state folder before returning to the original worktree still rebuilds.
    fs::remove_dir_all(shared_target.join(".fastgate-build-guard")).unwrap();
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc3, 0, "{r3}");
    assert_eq!(
        target_entry(&r3, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}

#[test]
fn build_folder_set_in_fastgate_toml_and_cargo_config_build_dir_is_guarded() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        format!("{TARGETS}target-dir = 'target/fg'\n"),
    )
    .unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\nbuild-dir = 'target/bd'\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(root, "mathlib", "", PASSING_LIB);
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    commit_workspace(root);
    let project = Project::new(sample);
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit with target-dir + build.build-dir must fail: {r2}"
    );
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn failed_build_still_records_compiled_dependency_so_mv_swap_is_caught() {
    let project = workspace();
    let root = project.sample.dir.path();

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
        target_entry(&r3, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}
