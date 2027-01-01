//! Permanent proofs for build-script inputs: deleted and added files (with and without
//! `rerun-if-changed`), folders named `target` inside a package, and future mtimes on unrelated
//! package files.

use super::{
    LEAF, assert_valid_run_json, build_script_workspace, settle_pass, write_with_restored_mtime,
};
use crate::common::{git, target};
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
    let root = project.dir.path();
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
    // rsync -a compares whole seconds by default. If it changes the directory
    // in the same second it may leave a newer subsecond mtime, and Cargo then
    // reruns the script without the guard. Restore the exact time after copying.
    let sync_cases = |source: &std::path::Path| {
        let cases = root.join("mathlib/cases");
        assert!(
            Command::new("rsync")
                .args(["-a", "--delete"])
                .arg(format!("{}/", source.display()))
                .arg(format!("{}/", cases.display()))
                .status()
                .unwrap()
                .success()
        );
        File::open(cases)
            .unwrap()
            .set_modified(old_dir_mtime)
            .unwrap();
    };
    File::options()
        .write(true)
        .open(more.join("d.txt"))
        .unwrap()
        .set_modified(old_dir_mtime)
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    let (rc1, r1) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // 1. Deleted file via rsync -a --delete (leaves cases/ mtime older than the build).
    sync_cases(&less);
    let (rc2, r2) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(rc2, 1, "deleted build-script input must fail: {r2}");
    assert_eq!(
        target(&r2, LEAF)["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // 2. Restore 3 files and pass, then add d.txt with old mtime and old folder mtime.
    fs::write(root.join("mathlib/cases/a.txt"), "a\n").unwrap();
    let (rc3, r3) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(rc3, 0, "{r3}");

    sync_cases(&more);
    let (rc4, r4) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(rc4, 1, "added build-script input must fail: {r4}");
    assert_eq!(
        target(&r4, LEAF)["stale_build_guard"]["retried"],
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
    let root = project.dir.path();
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

    let (rc1, r1) = run_targets(&project, &[], &[LEAF], &[]);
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
    let (rc2, r2) = run_targets(&project, &[], &[LEAF], &[]);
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
    let root = project.dir.path();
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
    let (edited, report) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(edited, 1, "the edited file must reach the test: {report}");

    fs::write(&value, "3\n").unwrap();
    settle_pass(&project);
    write_with_restored_mtime(&value, "4\n");
    let (edited, report) = run_targets(&project, &["--no-cache"], &[LEAF], &[]);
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
    let root = project.dir.path();

    let (rc1, r1) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(rc1, 0, "{r1}");

    write_with_restored_mtime(&root.join("mathlib/cases/target/n"), "4\n");
    let (rc2, r2) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit under cases/target/ must fail: {r2}"
    );
    assert_eq!(
        target(&r2, LEAF)["stale_build_guard"]["retried"],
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
    let root = project.dir.path();
    assert!(
        Command::new("touch")
            .args(["-d", "2030-01-01"])
            .arg(root.join("mathlib/asset.txt"))
            .status()
            .unwrap()
            .success()
    );

    let (rc1, r1) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(rc1, 0, "{r1}");

    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(root.join("mathlib/n.txt"), "4\n").unwrap();
    let (rc2, r2) = run_targets(&project, &[], &[LEAF], &[]);
    assert_eq!(
        rc2, 1,
        "future mtime on unrelated file must not mask normal edit to n.txt: {r2}"
    );
    assert_eq!(
        target(&r2, LEAF)["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );
}

#[test]
fn build_script_without_rerun_lines_tracks_files_inside_nested_git_submodule() {
    use super::{LEAF_TESTS, commit_workspace, configure};
    use crate::common::cargo::write_crate;
    use crate::common::{self, Sample};

    let project = Sample::new();
    let root = project.dir.path();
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
    configure(&project, "leaf", LEAF_TESTS);
    commit_workspace(root);

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &[LEAF], &[]);
    assert_eq!(rc1, 0, "{r1}");

    write_with_restored_mtime(&root.join("mathlib/vendor/v"), "4\n");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &[LEAF], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit inside nested Git submodule must fail: {r2}"
    );
}

/// Cargo builds `mathlib` and `leaf` again after a commit that changed no file, because the build
/// script watches Git, and after an edit of `mathlib`. The report tells the two apart.
#[test]
fn a_report_says_what_made_cargo_build_again() {
    let stamp = r#"fn main() {
    println!("cargo:rerun-if-changed=../.git/logs/HEAD");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, "pub const V: i32 = 3;\n").unwrap();
}
"#;
    let project = build_script_workspace(stamp, &[]);
    let root = project.dir.path();
    let built = || {
        let (exit, report) = run_targets(&project, &["--no-cache"], &[LEAF], &[]);
        assert_eq!(exit, 0, "{report:#}");
        assert_valid_run_json(&report);
        target(&report, LEAF)["rebuilt"].clone()
    };
    let first = built();
    assert_eq!(first[0]["packages"], 2, "{first:#}");
    assert_eq!(first[0]["cause"], Value::Null, "nothing to compare with");
    assert_eq!(built(), Value::Null, "Cargo compiled nothing");

    git(root, &["commit", "-q", "--allow-empty", "-m", "No file"]);
    let committed = built();
    let watches = serde_json::json!({ "mathlib": ["logs/HEAD"] });
    let git_moved = serde_json::json!({ "kind": "git", "watches": watches });
    assert_eq!(committed[0]["cause"], git_moved, "{committed:#}");
    assert_eq!(committed[0]["packages"], 2);

    let library = root.join("mathlib/src/lib.rs");
    let source = fs::read_to_string(&library).unwrap();
    fs::write(&library, format!("{source}pub fn more() {{}}\n")).unwrap();
    let edited = built();
    let cause = &edited[0]["cause"];
    assert_eq!(cause["kind"], "edit", "{edited:#}");
    assert_eq!(
        (&cause["package"], &cause["users"]),
        (&"mathlib".into(), &1.into())
    );
}
