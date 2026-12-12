//! The four review cases that broke the separate-lister design:
//! - ignored `Cargo.lock` beside `manifest = 'rust/Cargo.toml'`
//! - Cargo workspace manifest above the fastgate root (`manifest = '../Cargo.toml'`)
//! - `[cache] exclude = ['vendor']` with `include-ignored = ['vendor/gen/**']`
//! - `include-ignored = ['target/gen/**']`

use super::{
    LEAF2_ASSERT_3, assert_warned_not_stored_and_next_run_fails, finish_workspace_with_ignore,
    leaf_test_running_once, run, run_json_in, write_crate,
};
use crate::common::{Sample, git};
use crate::runners::rust_group::recording;
use std::fs;
use std::process::Command;

#[test]
fn ignored_lockfile_beside_subfolder_manifest_warns_and_stores_no_false_pass() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let rust = root.join("rust");
    fs::create_dir_all(&rust).expect("rust dir");
    fs::write(
        rust.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['leaf', 'leaf2']\nexclude = ['vendor']\n",
    )
    .expect("rust workspace");
    for (v, ret) in [(0, 3), (1, 4)] {
        let dir = rust.join(format!("vendor/dep-1.0.{v}"));
        fs::create_dir_all(dir.join("src")).expect("vendor dir");
        fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = 'dep'\nversion = '1.0.{v}'\nedition = '2021'\n"),
        )
        .expect("vendor manifest");
        fs::write(
            dir.join("src/lib.rs"),
            format!("pub fn v() -> i32 {{ {ret} }}\n"),
        )
        .expect("vendor lib");
        fs::write(
            dir.join(".cargo-checksum.json"),
            "{\"files\":{},\"package\":null}\n",
        )
        .expect("checksum");
    }
    fs::create_dir_all(root.join(".cargo")).expect(".cargo");
    fs::write(
        root.join(".cargo/config.toml"),
        "[source.crates-io]\nreplace-with = 'v'\n[source.v]\ndirectory = 'rust/vendor'\n",
    )
    .expect("cargo config");

    let dep = "[dependencies]\ndep = '1'\n";
    let leaf_rs = r#"#[test]
fn witness() {
    assert_eq!(dep::v(), 3);
    let rust_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let once = rust_dir.join("target/.fastgate-did-lock-swap");
    if !once.exists() {
        let l1 = std::fs::read(rust_dir.join("target/lock-1.0.1")).unwrap();
        std::fs::write(rust_dir.join("Cargo.lock"), l1).unwrap();
        std::fs::write(&once, "1").unwrap();
    }
}
"#;
    let leaf2_rs = "#[test]\nfn witness() { assert_eq!(dep::v(), 3); }\n";
    write_crate(&rust, "leaf", dep, leaf_rs);
    write_crate(&rust, "leaf2", dep, leaf2_rs);

    // Generate Cargo.lock for dep 1.0.1 first, stash it under gitignored target/, then generate for 1.0.0.
    fs::create_dir_all(rust.join("target")).expect("rust target");
    let gen1 = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(&rust)
        .output()
        .expect("cargo generate-lockfile 1.0.1");
    assert!(gen1.status.success(), "{gen1:?}");
    fs::copy(rust.join("Cargo.lock"), rust.join("target/lock-1.0.1")).expect("save l1");

    let stash = rust.join("target/dep-1.0.1-stash");
    fs::rename(rust.join("vendor/dep-1.0.1"), &stash).expect("hide 1.0.1");
    fs::remove_file(rust.join("Cargo.lock")).expect("rm lock");
    let gen0 = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(&rust)
        .output()
        .expect("cargo generate-lockfile 1.0.0");
    assert!(gen0.status.success(), "{gen0:?}");
    fs::rename(&stash, rust.join("vendor/dep-1.0.1")).expect("restore 1.0.1");

    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
manifest = 'rust/Cargo.toml'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
manifest = 'rust/Cargo.toml'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
";
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(root.join(".gitignore"), "Cargo.lock\ntarget\n").expect("gitignore");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "ignored lockfile fixture"]);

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
fn workspace_manifest_above_fastgate_root_warns_and_stores_no_false_pass() {
    let sample = Sample::new();
    let repo = sample.dir.path();
    let app = repo.join("app");
    fs::create_dir_all(&app).expect("app dir");
    fs::write(
        repo.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['app/leaf', 'app/leaf2']\n",
    )
    .expect("outer workspace");
    let leaf_rs = r#"#[test]
fn witness() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let once = repo.join("target/.fastgate-did-outer-manifest");
    if !once.exists() {
        let mut text = std::fs::read_to_string(repo.join("Cargo.toml")).unwrap();
        text.push_str("\n[profile.dev]\noverflow-checks = false\n");
        std::fs::write(repo.join("Cargo.toml"), text).unwrap();
        let _ = std::fs::create_dir_all(once.parent().unwrap());
        std::fs::write(&once, "1").unwrap();
    }
}
"#;
    let leaf2_rs = r#"#[test]
fn witness() {
    let x = std::hint::black_box(255u8);
    assert!(std::panic::catch_unwind(|| x + 1).is_err());
}
"#;
    write_crate(&app, "leaf", "", leaf_rs);
    write_crate(&app, "leaf2", "", leaf2_rs);

    let config = "
[share]
cpu = '1'
[target.leaf]
runner = 'rust'
manifest = '../Cargo.toml'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
[target.leaf2]
runner = 'rust'
manifest = '../Cargo.toml'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
";
    fs::write(app.join("fastgate.toml"), config).expect("config");
    fs::write(repo.join(".gitignore"), "/target\n").expect("gitignore");
    let lock = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(repo)
        .output()
        .expect("cargo generate-lockfile");
    assert!(lock.status.success(), "{lock:?}");
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "outer workspace fixture"]);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run_json_in(&app, sample.home.path(), &["leaf", "leaf2"], &path);
    assert_warned_not_stored_and_next_run_fails(
        &app,
        sample.home.path(),
        tools.path(),
        &path,
        &["leaf", "leaf2"],
        &doc,
        exit,
    );

    // Member manifest variant: both targets point at `leaf2/Cargo.toml` while Cargo reads
    // `[profile.dev]` from the parent workspace manifest `../Cargo.toml`.
    git(repo, &["checkout", "--", "Cargo.toml"]);
    fs::remove_file(repo.join("target/.fastgate-did-outer-manifest")).expect("clear marker");
    let member_config = config.replace(
        "manifest = '../Cargo.toml'",
        "manifest = 'leaf2/Cargo.toml'",
    );
    fs::write(app.join("fastgate.toml"), member_config).expect("member config");
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "member manifest variant"]);

    let tools2 = tempfile::tempdir().expect("tools2");
    let path2 = recording(tools2.path());
    let (doc2, exit2) = run_json_in(&app, sample.home.path(), &["leaf", "leaf2"], &path2);
    assert_warned_not_stored_and_next_run_fails(
        &app,
        sample.home.path(),
        tools2.path(),
        &path2,
        &["leaf", "leaf2"],
        &doc2,
        exit2,
    );
}

#[test]
fn cache_exclude_parent_of_include_ignored_warns_and_stores_no_false_pass() {
    let config = "
[share]
cpu = '1'
[cache]
include-ignored = ['vendor/gen/**']
exclude = ['vendor']
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
reads = ['vendor/gen/**']
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
reads = ['vendor/gen/**']
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2']\n",
    )
    .expect("workspace");
    fs::create_dir_all(root.join("vendor/gen")).expect("vendor/gen");
    fs::write(root.join("vendor/keep"), "k\n").expect("vendor/keep");
    fs::write(root.join("vendor/gen/v.in"), "3\n").expect("v.in");
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { include!(\"../../vendor/gen/v.in\") }\n",
    );
    let leaf_rs =
        leaf_test_running_once(r#"std::fs::write(root.join("vendor/gen/v.in"), "4\n").unwrap();"#);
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
    finish_workspace_with_ignore(root, "/target\n/vendor/gen\n");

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
fn include_ignored_inside_target_dir_warns_and_stores_no_false_pass() {
    let config = "
[share]
cpu = '1'
[cache]
include-ignored = ['target/gen/**']
[target.leaf]
runner = 'rust'
packages = ['leaf']
lib = true
cache-inputs = 'declared'
reads = ['target/gen/**']
[target.leaf2]
runner = 'rust'
packages = ['leaf2']
lib = true
cache-inputs = 'declared'
reads = ['target/gen/**']
";
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf', 'leaf2']\n",
    )
    .expect("workspace");
    fs::create_dir_all(root.join("target/gen")).expect("target/gen");
    fs::write(root.join("target/gen/v.in"), "3\n").expect("v.in");
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { include!(\"../../target/gen/v.in\") }\n",
    );
    let leaf_rs =
        leaf_test_running_once(r#"std::fs::write(root.join("target/gen/v.in"), "4\n").unwrap();"#);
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
    finish_workspace_with_ignore(root, "/target\n");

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
