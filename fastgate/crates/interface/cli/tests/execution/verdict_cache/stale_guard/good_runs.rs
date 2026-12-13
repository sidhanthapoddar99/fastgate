//! Permanent proofs that good runs stay green without false errors or unnecessary rebuilds:
//! symlinks to directories, dangling symlinks, `chmod` stat-memo refresh, nested external path
//! dependencies, and build scripts that write into `src/`.

use super::{
    FAILING_LIB, PASSING_LIB, TARGETS, build_script_workspace, commit_workspace, log_compile_count,
    target_entry, workspace, write_crate, write_with_restored_mtime,
};
use crate::common::Sample;
use crate::execution::verdict_cache::rust::{Project, run_targets};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

#[test]
fn symlink_to_dir_and_dangling_symlink_stay_green_without_thrashing() {
    let project = workspace();
    let root = project.sample.dir.path();
    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() { println!(\"cargo::rustc-check-cfg=cfg(x)\"); }\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    symlink("../docs", root.join("mathlib/docs")).unwrap();
    symlink("nowhere", root.join("mathlib/dangling")).unwrap();

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert!(target_entry(&r2, "leaf").get("stale_build_guard").is_none());
    assert_eq!(log_compile_count(&r2, "leaf"), 0, "must not thrash: {r2}");
}

/// A watched folder can hold a link back to itself, a file no one may read and more files than a
/// pass may list. None of them is a reason to build again.
#[test]
fn odd_watched_folder_settles_with_zero_compiles() {
    let build_rs = r#"fn main() {
    println!("cargo::rerun-if-changed=../proto");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("val.rs");
    std::fs::write(out, "pub const V: i32 = 3;\n").unwrap();
}
"#;
    let project = build_script_workspace(build_rs, &[("proto/a.proto", "a\n")]);
    let proto = project.sample.dir.path().join("proto");
    symlink(".", proto.join("back")).unwrap();
    fs::write(proto.join("private"), "x").unwrap();
    fs::set_permissions(proto.join("private"), fs::Permissions::from_mode(0o000)).unwrap();
    for i in 0..10_001 {
        fs::write(proto.join(format!("f{i}")), "").unwrap();
    }
    std::thread::sleep(Duration::from_millis(2100));

    let (first, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(first, 0, "{report}");
    let (second, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(second, 0, "{report}");
    assert!(
        target_entry(&report, "leaf")
            .get("stale_build_guard")
            .is_none(),
        "{report}"
    );
    assert_eq!(log_compile_count(&report, "leaf"), 0, "{report}");
}

#[test]
fn chmod_refreshes_stat_memo_without_triggering_a_rebuild() {
    let project = workspace();
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Change permissions (changes ctime) on mathlib/src/lib.rs without changing its bytes.
    let lib = root.join("mathlib/src/lib.rs");
    let mut perms = fs::metadata(&lib).unwrap().permissions();
    perms.set_mode(perms.mode() | 0o040);
    fs::set_permissions(&lib, perms).unwrap();

    // Edit leaf so leaf compiles while mathlib stays fresh with changed ctime.
    let mut leaf_src = fs::read_to_string(root.join("leaf/src/lib.rs")).unwrap();
    leaf_src.push_str("// comment\n");
    fs::write(root.join("leaf/src/lib.rs"), leaf_src).unwrap();

    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert!(
        target_entry(&r2, "leaf").get("stale_build_guard").is_none(),
        "chmod must not trigger guard retry: {r2}"
    );
    assert_eq!(
        log_compile_count(&r2, "leaf"),
        1,
        "only leaf should compile, not mathlib: {r2}"
    );

    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert!(target_entry(&r3, "leaf").get("stale_build_guard").is_none());
    assert_eq!(log_compile_count(&r3, "leaf"), 0, "{r3}");
}

#[test]
fn nested_external_path_dependencies_are_guarded_and_do_not_thrash() {
    let parent = tempfile::tempdir().unwrap();
    let ext = parent.path().join("ext");
    write_crate(&ext, "deep", "", PASSING_LIB);
    fs::write(
        ext.join("deep/build.rs"),
        "fn main() { println!(\"cargo::rerun-if-changed=build.rs\"); }\n",
    )
    .unwrap();
    write_crate(
        &ext,
        "mathlib",
        "[dependencies]\ndeep = { path = '../deep' }\n",
        "pub fn value() -> i32 { deep::value() }\n",
    );

    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), TARGETS).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(
        root,
        "leaf",
        &format!(
            "[dependencies]\nmathlib = {{ path = '{}' }}\n",
            ext.join("mathlib").display()
        ),
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    commit_workspace(root);
    let project = Project::new(sample);

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Unchanged rerun compiles nothing.
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert!(target_entry(&r2, "leaf").get("stale_build_guard").is_none());
    assert_eq!(log_compile_count(&r2, "leaf"), 0, "{r2}");

    // Restored-mtime edit in the nested external dep `deep` is caught and fails the test.
    write_with_restored_mtime(&ext.join("deep/src/lib.rs"), FAILING_LIB);
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(
        rc3, 1,
        "restored-mtime edit in transitive external path dep must fail: {r3}"
    );
    assert_eq!(
        target_entry(&r3, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}

#[test]
fn build_script_writing_into_src_converges_without_thrashing() {
    let project = workspace();
    let root = project.sample.dir.path();
    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() {\n    println!(\"cargo::rerun-if-changed=in.txt\");\n    std::fs::write(\"src/gen.rs\", std::fs::read(\"in.txt\").unwrap()).unwrap();\n}\n",
    )
    .unwrap();
    fs::write(root.join("mathlib/in.txt"), "pub const V: i32 = 3;\n").unwrap();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "#[path = \"gen.rs\"]\nmod g;\npub fn value() -> i32 { g::V }\n",
    )
    .unwrap();

    // Run 1 creates src/gen.rs from mathlib's own build script and records mathlib right away.
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Run 2 compiles nothing and triggers no guard retry.
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert!(
        target_entry(&r2, "leaf").get("stale_build_guard").is_none(),
        "build-script-generated file must settle on run 1 without retrying on run 2: {r2}"
    );
    assert_eq!(
        log_compile_count(&r2, "leaf"),
        0,
        "second unchanged run must compile nothing: {r2}"
    );

    // Run 3 also compiles nothing.
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert!(target_entry(&r3, "leaf").get("stale_build_guard").is_none());
    assert_eq!(log_compile_count(&r3, "leaf"), 0, "{r3}");
}
