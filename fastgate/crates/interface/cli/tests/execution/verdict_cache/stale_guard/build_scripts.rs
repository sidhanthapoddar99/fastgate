//! Permanent proofs for build-script inputs: deleted and added files (with and without
//! `rerun-if-changed`), folders named `target` inside a package, and future mtimes on unrelated
//! package files.

use super::{build_script_workspace, settle_pass, target_entry, write_with_restored_mtime};
use crate::execution::verdict_cache::rust::run_targets;
use serde_json::Value;
use std::fs::{self, File};
use std::process::Command;

const COUNT_CASES_RERUN: &str = r#"fn main() {
    let mut n = 0usize;
    for entry in std::fs::read_dir("cases").unwrap() {
        let _ = entry.unwrap();
        n += 1;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, format!("pub const V: i32 = {n};\n")).unwrap();
    println!("cargo::rerun-if-changed=cases");
}
"#;

const COUNT_CASES_NO_RERUN: &str = r#"fn main() {
    let mut n = 0usize;
    for entry in std::fs::read_dir("cases").unwrap() {
        let _ = entry.unwrap();
        n += 1;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, format!("pub const V: i32 = {n};\n")).unwrap();
}
"#;

#[test]
fn deleted_and_added_build_script_input_under_rerun_dir_is_caught() {
    let project = build_script_workspace(
        COUNT_CASES_RERUN,
        &[
            ("mathlib/cases/a.txt", "a\n"),
            ("mathlib/cases/b.txt", "b\n"),
            ("mathlib/cases/c.txt", "c\n"),
        ],
    );
    let root = project.sample.dir.path();
    let staging = tempfile::tempdir().unwrap();

    // Prepare a snapshot with a.txt removed (older than the build) and one with d.txt added.
    let less = staging.path().join("less");
    let more = staging.path().join("more");
    for dst in [&less, &more] {
        assert!(
            Command::new("cp")
                .args(["-a"])
                .arg(root.join("mathlib/cases"))
                .arg(dst)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::remove_file(less.join("a.txt")).unwrap();
    fs::write(more.join("d.txt"), "d\n").unwrap();
    let old_dir_mtime = fs::metadata(root.join("mathlib/cases"))
        .unwrap()
        .modified()
        .unwrap();
    // Restore folder mtime on both staging copies so rsync -a restores the older dir mtime too.
    for dst in [&less, &more] {
        assert!(
            Command::new("touch")
                .args(["-r"])
                .arg(root.join("mathlib/cases"))
                .arg(dst)
                .status()
                .unwrap()
                .success()
        );
    }
    File::options()
        .write(true)
        .open(more.join("d.txt"))
        .unwrap()
        .set_modified(old_dir_mtime)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // 1. Deleted file via rsync -a --delete (leaves cases/ mtime older than the build).
    assert!(
        Command::new("rsync")
            .args(["-a", "--delete"])
            .arg(format!("{}/", less.display()))
            .arg(format!("{}/", root.join("mathlib/cases").display()))
            .status()
            .unwrap()
            .success()
    );
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc2, 1, "deleted build-script input must fail: {r2}");
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // 2. Restore 3 files and pass, then add d.txt with old mtime and old folder mtime.
    fs::write(root.join("mathlib/cases/a.txt"), "a\n").unwrap();
    let (rc3, r3) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");

    assert!(
        Command::new("rsync")
            .args(["-a", "--delete"])
            .arg(format!("{}/", more.display()))
            .arg(format!("{}/", root.join("mathlib/cases").display()))
            .status()
            .unwrap()
            .success()
    );
    let (rc4, r4) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc4, 1, "added build-script input must fail: {r4}");
    assert_eq!(
        target_entry(&r4, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r4}"
    );
}

#[test]
fn deleted_build_script_input_without_rerun_is_caught() {
    let project = build_script_workspace(
        COUNT_CASES_NO_RERUN,
        &[
            ("mathlib/cases/a.txt", "a\n"),
            ("mathlib/cases/b.txt", "b\n"),
            ("mathlib/cases/c.txt", "c\n"),
        ],
    );
    let root = project.sample.dir.path();
    let staging = tempfile::tempdir().unwrap();
    let less = staging.path().join("less");
    assert!(
        Command::new("cp")
            .args(["-a"])
            .arg(root.join("mathlib/cases"))
            .arg(&less)
            .status()
            .unwrap()
            .success()
    );
    fs::remove_file(less.join("a.txt")).unwrap();
    assert!(
        Command::new("touch")
            .args(["-r"])
            .arg(root.join("mathlib/cases"))
            .arg(&less)
            .status()
            .unwrap()
            .success()
    );
    std::thread::sleep(std::time::Duration::from_millis(50));

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    assert!(
        Command::new("rsync")
            .args(["-a", "--delete"])
            .arg(format!("{}/", less.display()))
            .arg(format!("{}/", root.join("mathlib/cases").display()))
            .status()
            .unwrap()
            .success()
    );
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "deleted input in non-rerun build script must fail: {r2}"
    );
}

/// With an `include` list Cargo takes the package's files from the disk, ignored ones too, and a
/// build script that names no input watches them all.
#[test]
fn ignored_file_named_by_package_include_is_watched() {
    let build_rs = r#"fn main() {
    let value = std::fs::read_to_string("data/value.txt").unwrap();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, format!("pub const V: i32 = {};\n", value.trim())).unwrap();
}
"#;
    let project = build_script_workspace(build_rs, &[(".gitignore", "/target\n/mathlib/data\n")]);
    let root = project.sample.dir.path();
    let value = root.join("mathlib/data/value.txt");
    fs::create_dir(value.parent().unwrap()).unwrap();
    fs::write(&value, "3\n").unwrap();
    fs::write(
        root.join("mathlib/Cargo.toml"),
        "[package]\nname = 'mathlib'\nversion = '0.1.0'\nedition = '2024'\n\
         include = ['src/**', 'build.rs', '/data/']\n",
    )
    .unwrap();
    settle_pass(&project);

    fs::write(&value, "4\n").unwrap();
    let (edited, report) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(edited, 1, "the edited file must reach the test: {report}");

    fs::write(&value, "3\n").unwrap();
    settle_pass(&project);
    write_with_restored_mtime(&value, "4\n");
    let (edited, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(edited, 1, "also under its old time: {report}");
}

#[test]
fn folder_named_target_inside_package_is_not_excluded() {
    let build_rs = r#"fn main() {
    let n = std::fs::read_to_string("cases/target/n").unwrap();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, format!("pub const V: i32 = {};\n", n.trim())).unwrap();
    println!("cargo::rerun-if-changed=cases");
}
"#;
    let project = build_script_workspace(build_rs, &[("mathlib/cases/target/n", "3\n")]);
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    write_with_restored_mtime(&root.join("mathlib/cases/target/n"), "4\n");
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit under cases/target/ must fail: {r2}"
    );
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn future_mtime_on_unrelated_file_does_not_hide_build_script_edit() {
    let build_rs = r#"fn main() {
    let n = std::fs::read_to_string("n.txt").unwrap();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, format!("pub const V: i32 = {};\n", n.trim())).unwrap();
}
"#;
    let project = build_script_workspace(
        build_rs,
        &[("mathlib/n.txt", "3\n"), ("mathlib/asset.txt", "x\n")],
    );
    let root = project.sample.dir.path();
    assert!(
        Command::new("touch")
            .args(["-d", "2030-01-01"])
            .arg(root.join("mathlib/asset.txt"))
            .status()
            .unwrap()
            .success()
    );

    let (rc1, r1) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(root.join("mathlib/n.txt"), "4\n").unwrap();
    let (rc2, r2) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "future mtime on unrelated file must not mask normal edit to n.txt: {r2}"
    );
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn build_script_without_rerun_lines_tracks_files_inside_nested_git_submodule() {
    use super::{commit_workspace, write_crate};
    use crate::common::{self, Sample};
    use crate::execution::verdict_cache::rust::Project;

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
        "build = 'build.rs'\n",
        "include!(concat!(env!(\"OUT_DIR\"), \"/g.rs\"));\n",
    );
    let vendor = root.join("mathlib/vendor");
    fs::create_dir_all(&vendor).unwrap();
    fs::write(vendor.join("v"), "3\n").unwrap();
    common::git(&vendor, &["init", "-q"]);
    common::git(&vendor, &["add", "."]);
    common::git(&vendor, &["commit", "-qm", "sub"]);
    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() {\n\
            let n = std::fs::read_to_string(\"vendor/v\").unwrap();\n\
            let out = std::env::var(\"OUT_DIR\").unwrap();\n\
            std::fs::write(format!(\"{out}/g.rs\"), format!(\"pub fn value() -> i32 {{ {} }}\", n.trim())).unwrap();\n\
        }\n",
    )
    .unwrap();
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '30s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    write_with_restored_mtime(&root.join("mathlib/vendor/v"), "4\n");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit inside nested Git submodule must fail: {r2}"
    );
}
