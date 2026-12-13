//! Permanent proofs of which fresh units the guard trusts: none above a unit compiled in the same
//! call, none whose file, folder or link was swapped during its build, and no record that another
//! unit's memo refresh wrote over. Also the target names and the doctest-only targets it must know.

use super::{
    FAILING_LIB, PASSING_LIB, commit_workspace, log_compile_count, records, target_entry,
    workspace, write_crate, write_with_restored_mtime,
};
use crate::common::Sample;
use crate::execution::verdict_cache::rust::{Project, run_targets};
use serde_json::Value;
use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, SystemTime};

fn find_hash_file(target_dir: &Path, pkg: &str, prefix: &str) -> std::path::PathBuf {
    let pkg_dir = target_dir.join("debug/build").join(pkg);
    for entry in fs::read_dir(&pkg_dir).unwrap().flatten() {
        let fp = entry.path().join("fingerprint");
        if let Ok(files) = fs::read_dir(&fp) {
            for f in files.flatten() {
                let p = f.path();
                if p.extension().is_none()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(prefix))
                {
                    return p;
                }
            }
        }
    }
    panic!(
        "hash file `{prefix}*` not found under {}",
        pkg_dir.display()
    );
}

#[test]
fn compiled_dependency_with_fresh_dependent_rebuilds_dependent_and_never_stores_false_pass() {
    let project = workspace();
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Simulate an interrupted run that already emptied `mathlib`'s hash file after an old-time
    // edit: on the next call, Cargo compiles `mathlib` while calling `leaf` fresh.
    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
    let math_hash = find_hash_file(&root.join("target"), "mathlib", "lib-mathlib");
    File::options()
        .write(true)
        .open(&math_hash)
        .unwrap()
        .set_len(0)
        .unwrap();

    let (rc2, r2) = run_targets(&project, &["--why"], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "fresh dependent of compiled dependency must rebuild and fail: {r2}"
    );
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // Repeat run must also fail cleanly with zero guard retries (no false pass stored).
    let (rc3, r3) = run_targets(&project, &["--why"], &["leaf"], &[]);
    assert_eq!(rc3, 1, "{r3}");
    assert!(target_entry(&r3, "leaf").get("stale_build_guard").is_none());
}

/// A Cargo that is killed while it records a unit leaves some of its files out and still calls the
/// unit fresh. Cargo then builds that unit again, and the next run needs nothing more.
#[test]
fn unit_that_a_killed_cargo_left_half_written_is_built_again() {
    let project = workspace();
    let root = project.sample.dir.path();
    let target = root.join("target");
    let (code, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(code, 0, "{report}");

    let fingerprint = |pkg, prefix| find_hash_file(&target, pkg, prefix);
    let leaf_unit = fingerprint("leaf", "test-lib-leaf");
    let leaf_unit = leaf_unit.ancestors().nth(2).unwrap();
    let leaf_files = fs::read_dir(leaf_unit.join("out")).unwrap().flatten();
    let dep_info = leaf_files
        .map(|file| file.path())
        .find(|path| path.extension().is_some_and(|kind| kind == "d"));
    let missing = [
        fingerprint("mathlib", "lib-mathlib").with_extension("json"),
        fingerprint("leaf", "test-lib-leaf").with_extension("json"),
        dep_info.expect("the unit's dep-info"),
    ];
    for file in missing {
        fs::remove_file(&file).unwrap();
        for record in records(&target.join(".fastgate-build-guard")) {
            fs::remove_file(record).unwrap();
        }
        let (code, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
        assert_eq!(code, 0, "without {}: {report}", file.display());
        assert!(file.is_file(), "{} was not made again", file.display());
        let (code, report) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(log_compile_count(&report, "leaf"), 0, "{report}");
    }

    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
    let (code, report) = run_targets(&project, &[], &["leaf"], &[]);
    assert_eq!(code, 1, "the guard still sees an old-time edit: {report}");
}

#[test]
fn hyphenated_target_names_across_every_kind_stay_green_on_warm_runs() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['my-app', 'my-lib', 'my-cdylib', 'my-macro']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();

    // Hyphenated library (`lib`).
    write_crate(root, "my-lib", "", "pub fn value() -> i32 { 3 }\n");
    // Hyphenated `cdylib` + `rlib`.
    write_crate(
        root,
        "my-cdylib",
        "[lib]\ncrate-type = ['cdylib', 'rlib']\n",
        "#[unsafe(no_mangle)]\npub extern \"C\" fn c_value() -> i32 { 3 }\n",
    );
    // Hyphenated `proc-macro`.
    write_crate(
        root,
        "my-macro",
        "[lib]\nproc-macro = true\n",
        "use proc_macro::TokenStream;\n#[proc_macro]\npub fn pass_through(i: TokenStream) -> TokenStream { i }\n",
    );
    // Hyphenated package with `lib`, default `bin` (`my-app`), extra `bin` (`my-tool`),
    // integration `test` (`my-it`), plain `example` (`ex-one`), `cdylib` `example` (`ex-cdylib`),
    // and `bench` (`my-bench`).
    let app = root.join("my-app");
    fs::create_dir_all(app.join("src/bin")).unwrap();
    fs::create_dir_all(app.join("tests")).unwrap();
    fs::create_dir_all(app.join("examples")).unwrap();
    fs::create_dir_all(app.join("benches")).unwrap();
    fs::write(
        app.join("Cargo.toml"),
        "\
[package]
name = 'my-app'
version = '0.1.0'
edition = '2024'

[dependencies]
my-lib = { path = '../my-lib' }
my-cdylib = { path = '../my-cdylib' }
my-macro = { path = '../my-macro' }

[[example]]
name = 'ex-cdylib'
crate-type = ['cdylib']

[[bench]]
name = 'my-bench'
harness = false
",
    )
    .unwrap();
    fs::write(
        app.join("src/lib.rs"),
        "my_macro::pass_through! { pub fn v() -> i32 { my_lib::value() } }\n#[test] fn lib_ok() { assert_eq!(v(), 3); }\n",
    )
    .unwrap();
    fs::write(
        app.join("src/main.rs"),
        "fn main() { println!(\"{}\", my_app::v()); }\n",
    )
    .unwrap();
    fs::write(
        app.join("src/bin/my-tool.rs"),
        "fn main() { println!(\"{}\", my_app::v()); }\n",
    )
    .unwrap();
    fs::write(
        app.join("tests/my-it.rs"),
        "\
#[test]
fn bins_exist() {
    assert!(std::path::Path::new(env!(\"CARGO_BIN_EXE_my-app\")).exists());
    assert!(std::path::Path::new(env!(\"CARGO_BIN_EXE_my-tool\")).exists());
}
",
    )
    .unwrap();
    fs::write(
        app.join("examples/ex-one.rs"),
        "fn main() { println!(\"{}\", my_app::v()); }\n",
    )
    .unwrap();
    fs::write(
        app.join("examples/ex-cdylib.rs"),
        "#[unsafe(no_mangle)]\npub extern \"C\" fn ex_val() -> i32 { my_app::v() }\n",
    )
    .unwrap();
    fs::write(app.join("benches/my-bench.rs"), "fn main() {}\n").unwrap();
    fs::write(
        root.join("fastgate.toml"),
        "[target.app]\nrunner = 'rust'\npackages = ['my-app']\nbudget = '60s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["app"], &[]);
    assert_eq!(rc1, 0, "cold run of hyphenated targets failed: {r1}");

    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["app"], &[]);
    assert_eq!(rc2, 0, "warm run of hyphenated targets must not fail: {r2}");
    assert!(target_entry(&r2, "app").get("stale_build_guard").is_none());
    assert_eq!(log_compile_count(&r2, "app"), 0, "{r2}");
}

#[test]
fn outside_include_folder_swapped_during_build_is_not_recorded() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    fs::create_dir_all(root.join("shared")).unwrap();
    fs::create_dir_all(root.join("shared2")).unwrap();
    fs::write(root.join("shared/v.txt"), "3\n").unwrap();
    fs::write(root.join("shared2/v.txt"), "4\n").unwrap();
    // Backdate both files so mtime looks old.
    let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    for rel in ["shared/v.txt", "shared2/v.txt"] {
        File::options()
            .write(true)
            .open(root.join(rel))
            .unwrap()
            .set_modified(old_time)
            .unwrap();
    }
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { include!(\"../../shared/v.txt\") }\n",
    );
    // leaf's build script runs after mathlib compiles and swaps shared -> shared2 during Run 1.
    write_crate(
        root,
        "leaf",
        "[build-dependencies]\nmathlib = { path = '../mathlib' }\n[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("leaf/build.rs"),
        format!(
            "fn main() {{\n\
                println!(\"cargo::rerun-if-changed=build.rs\");\n\
                let r = std::path::Path::new({:?});\n\
                if r.join(\"shared2\").exists() {{\n\
                    std::fs::rename(r.join(\"shared\"), r.join(\"shared.old\")).unwrap();\n\
                    std::fs::rename(r.join(\"shared2\"), r.join(\"shared\")).unwrap();\n\
                }}\n\
            }}\n",
            root.to_str().unwrap()
        ),
    )
    .unwrap();
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '30s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1 compiles mathlib with 3, then leaf/build.rs swaps in shared2 (4) before it is recorded.
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Run 2 must NOT trust mathlib as recorded with 4; it must rebuild and fail.
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "swapped outside include during build must fail on run 2: {r2}"
    );
}

#[test]
fn package_src_folder_swapped_away_and_back_during_build_is_not_recorded() {
    let aux = tempfile::tempdir().unwrap();
    let sample = Sample::new();
    let root = sample.dir.path();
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
        "#[test] fn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '30s'\n",
    )
    .unwrap();
    commit_workspace(root);

    let k3 = aux.path().join("k3");
    let k4 = aux.path().join("k4");
    fs::create_dir_all(&k4).unwrap();
    fs::write(k4.join("lib.rs"), FAILING_LIB).unwrap();
    let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    for p in [root.join("mathlib/src/lib.rs"), k4.join("lib.rs")] {
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
    }
    let sw_flag = aux.path().join("sw");
    let wrapper = aux.path().join("rw.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n\
            for a in \"$@\"; do\n\
                if [ \"$a\" = \"mathlib\" ] && [ ! -e '{sw}' ]; then\n\
                    : > '{sw}'\n\
                    mv '{src}' '{k3}'\n\
                    mv '{k4}' '{src}'\n\
                    \"$@\"\n\
                    rc=$?\n\
                    mv '{src}' '{k4}'\n\
                    mv '{k3}' '{src}'\n\
                    exit $rc\n\
                fi\n\
            done\n\
            exec \"$@\"\n",
            sw = sw_flag.display(),
            src = root.join("mathlib/src").display(),
            k3 = k3.display(),
            k4 = k4.display(),
        ),
    )
    .unwrap();
    let mut perms = fs::metadata(&wrapper).unwrap().permissions();
    perms.set_mode(0o700);
    fs::set_permissions(&wrapper, perms).unwrap();

    let project = Project::new(sample);
    let env = [("RUSTC_WRAPPER", wrapper.to_str().unwrap())];

    // Run 1: wrapper swaps `mathlib/src` to `k4` (failing) while rustc runs, then swaps `k3`
    // (passing) back so `mathlib/src/lib.rs` has its exact original file identity!
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc1, 1, "run 1 compiled against swapped k4: {r1}");

    // Run 2: mathlib's directory identity changed in Run 1, so mathlib was NOT recorded; Run 2
    // rebuilds against the real `mathlib/src/lib.rs` (passing) and succeeds!
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(
        rc2, 0,
        "run 2 must rebuild after src folder swap-and-back and pass: {r2}"
    );
}

#[test]
fn symlinked_crate_including_parent_path_resolves_through_os_not_lexical_clean() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("ext/in")).unwrap();
    fs::create_dir_all(root.join("crates")).unwrap();
    write_crate(
        &root.join("ext/in"),
        "mathlib",
        "",
        "pub fn value() -> i32 { include!(\"../../data.txt\") }\n",
    );
    fs::write(root.join("ext/in/data.txt"), "3\n").unwrap();
    symlink("../ext/in/mathlib", root.join("crates/mathlib")).unwrap();
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../crates/mathlib' }\n",
        "#[test] fn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['leaf', 'crates/mathlib']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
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

    write_with_restored_mtime(&root.join("ext/in/data.txt"), "4\n");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(
        rc2, 1,
        "restored-mtime edit to ../../data.txt across symlinked crate must fail: {r2}"
    );
}

#[test]
fn doc_only_target_catches_restored_mtime_edit_in_dependency() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'd']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(root, "mathlib", "", PASSING_LIB);
    write_crate(
        root,
        "d",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "/// ```\n/// assert_eq!(d::w(), 3);\n/// ```\npub fn w() -> i32 { mathlib::value() }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.d]\nrunner = 'rust'\npackages = ['d']\ndoc = true\nbudget = '60s'\ncache-inputs = 'declared'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["d"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["d"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert!(target_entry(&r2, "d").get("stale_build_guard").is_none());

    write_with_restored_mtime(&root.join("mathlib/src/lib.rs"), FAILING_LIB);
    let (rc3, r3) = run_targets(&project, &[], &["d"], &[]);
    assert_eq!(
        rc3, 1,
        "doc-only target must catch restored-mtime edit in dependency: {r3}"
    );
    assert_eq!(
        target_entry(&r3, "d")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r3}"
    );
}

#[test]
fn memo_update_never_overwrites_a_unit_compiled_in_the_same_run() {
    let project = workspace();
    let root = project.sample.dir.path();

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");

    // Rewrite leaf with identical bytes (new ctime, so its memo is refreshed) while also
    // making a same-length restored-mtime edit to mathlib (triggers retry that compiles leaf too).
    let leaf_path = root.join("leaf/src/lib.rs");
    let leaf_bytes = fs::read(&leaf_path).unwrap();
    let leaf_mtime = fs::metadata(&leaf_path).unwrap().modified().unwrap();
    fs::write(&leaf_path, &leaf_bytes).unwrap();
    File::options()
        .write(true)
        .open(&leaf_path)
        .unwrap()
        .set_modified(leaf_mtime)
        .unwrap();
    write_with_restored_mtime(
        &root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 {1+2}\n",
    );

    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert_eq!(
        target_entry(&r2, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r2}"
    );

    // Next run must trust the newly compiled leaf record with zero retries and zero compiles!
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert!(
        target_entry(&r3, "leaf").get("stale_build_guard").is_none(),
        "memo_update must not have overwritten newly compiled leaf record: {r3}"
    );
    assert_eq!(log_compile_count(&r3, "leaf"), 0, "{r3}");
}
