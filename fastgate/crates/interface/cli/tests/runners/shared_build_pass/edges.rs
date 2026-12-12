//! Streaming early cases, shared `cargo metadata`, and pass-key edge inputs (files outside
//! package folders, `include-ignored` files, and targets edited behind symlinks).

use super::{
    LEAF2_ASSERT_3, assert_warned_not_stored_and_next_run_fails, finish_workspace,
    finish_workspace_with_ignore, leaf_test_running_once, run, write_crate,
};
use crate::common::Sample;
use crate::runners::rust_group::{calls, logged, recording};
use std::fs;

#[test]
fn streaming_early_case_never_stores_stale_pass_after_edit() {
    let config = "
[share]
cpu = '2'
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
    write_crate(root, "mathlib", "", "pub fn marker() -> i32 { 1 }\n");
    fs::write(root.join("mathlib/data.txt"), "good\n").expect("data.txt");
    for name in ["leaf", "leaf2"] {
        write_crate(
            root,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            &format!(
                r#"#[test]
fn reads_data() {{
    let _ = mathlib::marker();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let data = std::fs::read_to_string(root.join("mathlib/data.txt")).unwrap();
    let mark = root.join("target/.fastgate-started-{name}");
    let _ = std::fs::create_dir_all(mark.parent().unwrap());
    let _ = std::fs::write(&mark, "1");
    assert_eq!(data.trim(), "good");
}}
"#
            ),
        );
    }
    write_crate(root, "trailer", "", "#[test]\nfn witness() {}\n");
    fs::write(
        root.join("trailer/build.rs"),
        r#"fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let once = root.join("target/.fastgate-stream-edit-done");
    if once.exists() {
        return;
    }
    let a = root.join("target/.fastgate-started-leaf");
    let b = root.join("target/.fastgate-started-leaf2");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (!a.exists() || !b.exists()) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if a.exists() && b.exists() {
        std::fs::write(root.join("mathlib/data.txt"), "bad\n").unwrap();
        let _ = std::fs::create_dir_all(once.parent().unwrap());
        std::fs::write(&once, "1").unwrap();
    }
}
"#,
    )
    .expect("trailer/build.rs");
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["leaf", "leaf2", "trailer"], &path);
    assert!(
        root.join("target/.fastgate-stream-edit-done").exists(),
        "test setup did not trigger early streaming cases during build: {doc}"
    );
    assert_eq!(exit, 0, "first run keeps tests' own result: {doc}");
    assert_eq!(
        calls(tools.path()).len(),
        1,
        "first run must not rebuild Cargo mid-run"
    );
    // Both leaf and leaf2 started before trailer edited data.txt, so their own before != after
    // refuses storage without emitting FG6034.
    super::assert_no_stale_warning(&doc);
    let (again, code) = run(&sample, &["leaf", "leaf2", "trailer"], &path);
    assert_eq!(
        code, 1,
        "follow-up run must fail and never reuse a false pass: {again}"
    );
    for name in ["leaf", "leaf2"] {
        assert_eq!(
            crate::runners::rust_group::target(&again, name)["status"],
            "failed",
            "{name} must fail on follow-up run: {again}"
        );
    }
}

#[test]
fn shared_metadata_reasks_after_new_member_folder_or_changed_lockfile() {
    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['crates/*']\n",
    )
    .expect("workspace");
    let add_member = r#"#[test]
fn witness() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    let extra = root.join("crates/extra");
    if !extra.exists() {
        std::fs::create_dir_all(extra.join("src")).unwrap();
        std::fs::write(
            extra.join("Cargo.toml"),
            "[package]\nname = 'extra'\nversion = '0.1.0'\nedition = '2024'\n",
        ).unwrap();
        std::fs::write(extra.join("src/lib.rs"), "pub fn extra() {}\n").unwrap();
    }
}
"#;
    write_crate(root, "crates/leaf", "", add_member);
    write_crate(root, "crates/leaf2", "", "#[test]\nfn witness() {}\n");
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (_doc, _exit) = run(&sample, &["leaf", "leaf2", "--no-cache"], &path);
    let meta_calls = logged(tools.path(), "metadata");
    assert_eq!(
        meta_calls.len(),
        2,
        "shared cargo metadata must not be reused across glob workspace members: {meta_calls:?}"
    );

    let sample2 = Sample::new();
    let root2 = sample2.dir.path();
    fs::write(root2.join("fastgate.toml"), config).expect("config");
    fs::write(
        root2.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['crates/leaf', 'crates/leaf2']\n",
    )
    .expect("workspace");
    let corrupt_lock = r#"#[test]
fn witness() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    std::fs::write(root.join("Cargo.lock"), "not valid toml [[[\n").unwrap();
}
"#;
    write_crate(root2, "crates/leaf", "", corrupt_lock);
    write_crate(root2, "crates/leaf2", "", "#[test]\nfn witness() {}\n");
    finish_workspace(root2);

    let tools2 = tempfile::tempdir().expect("tools");
    let path2 = recording(tools2.path());
    let (_doc2, _exit2) = run(&sample2, &["leaf", "leaf2", "--no-cache"], &path2);
    let meta_calls2 = logged(tools2.path(), "metadata");
    assert_eq!(
        meta_calls2.len(),
        2,
        "shared cargo metadata must not be reused after Cargo.lock changed: {meta_calls2:?}"
    );
}

#[test]
fn included_file_outside_package_warns_stores_no_pass_and_next_run_fails() {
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
reads = ['shared/val.in']
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2']\n",
    )
    .expect("workspace");
    fs::create_dir_all(root.join("shared")).expect("shared dir");
    fs::write(root.join("shared/val.in"), "3\n").expect("val.in");
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { include_str!(\"../../shared/val.in\").trim().parse().unwrap() }\n",
    );
    let leaf_rs =
        leaf_test_running_once(r#"std::fs::write(root.join("shared/val.in"), "4\n").unwrap();"#);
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

#[test]
fn include_ignored_file_warns_stores_no_pass_and_next_run_fails() {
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
include-ignored = ['generated/**']
reads = ['generated/**']
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2']\n",
    )
    .expect("workspace");
    fs::create_dir_all(root.join("generated")).expect("generated dir");
    fs::write(root.join("generated/val.in"), "3\n").expect("val.in");
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { include_str!(\"../../generated/val.in\").trim().parse().unwrap() }\n",
    );
    let leaf_rs =
        leaf_test_running_once(r#"std::fs::write(root.join("generated/val.in"), "4\n").unwrap();"#);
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
    finish_workspace_with_ignore(root, "/target\n/generated/\n");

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

#[cfg(unix)]
#[test]
fn file_behind_symlink_warns_stores_no_pass_and_next_run_fails() {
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
    fs::create_dir_all(root.join("ignored_store")).expect("ignored_store dir");
    fs::write(root.join("ignored_store/val.in"), "3\n").expect("val.in");
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { include_str!(\"linked.in\").trim().parse().unwrap() }\n",
    );
    std::os::unix::fs::symlink(
        "../../ignored_store/val.in",
        root.join("mathlib/src/linked.in"),
    )
    .expect("symlink");
    let leaf_rs = leaf_test_running_once(
        r#"std::fs::write(root.join("ignored_store/val.in"), "4\n").unwrap();"#,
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
    finish_workspace_with_ignore(root, "/target\n/ignored_store/\n");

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
