//! Permanent proofs that the guard and Cargo agree from run to run:
//! - Exact dependency matching by fingerprint hash and target kind (never treating a test file
//!   like `cli/tests/api.rs` or a `#[cfg(test)]` module as a library dependency).
//! - Gitignored generated folders/files inside a package settling with zero compiles on reruns.
//! - Compiler and wrapper resolution from `.cargo/config.toml` (`build.rustc`, `build.rustc-wrapper`).
//! - Concurrent builds in one folder under the exclusive retry lock never hitting exit 3.

use super::{
    FAILING_LIB, PASSING_LIB, commit_workspace, target_entry, write_crate,
    write_with_restored_mtime,
};
use crate::common::Sample;
use crate::execution::verdict_cache::rust::{Project, run_targets};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

#[test]
fn always_rerun_build_script_with_test_named_like_crate_never_exits_3() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['api', 'cli', 'web']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(root, "api", "", PASSING_LIB);
    write_crate(root, "cli", "", "pub fn c() {}\n");
    fs::write(
        root.join("cli/build.rs"),
        "fn main() { println!(\"cargo::rerun-if-changed=does-not-exist\"); }\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("cli/tests")).unwrap();
    fs::write(
        root.join("cli/tests/api.rs"),
        "#[test] fn ok() { cli::c(); }\n",
    )
    .unwrap();
    write_crate(
        root,
        "web",
        "[dependencies]\napi = { path = '../api' }\n",
        "#[test] fn w() { assert_eq!(api::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.all]\nrunner = 'rust'\nbudget = '60s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    for run_num in 1..=3 {
        let (rc, report) = run_targets(&project, &["--no-cache"], &["all"], &[]);
        assert_eq!(rc, 0, "run {run_num} must exit 0, not exit 3: {report}");
        assert!(
            target_entry(&report, "all")["stale_build_guard"].is_null(),
            "run {run_num} must not falsely flag web: {report}"
        );
    }
}

#[test]
fn editing_test_only_module_does_not_flag_dependents_or_trigger_guard_retry() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'l1', 'l2']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(
        root,
        "mathlib",
        "",
        "pub fn value() -> i32 { 3 }\n#[cfg(test)] mod tests;\n",
    );
    fs::write(root.join("mathlib/src/tests.rs"), "#[test] fn t() {}\n").unwrap();
    for leaf in ["l1", "l2"] {
        write_crate(
            root,
            leaf,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            "#[test] fn ok() { assert_eq!(mathlib::value(), 3); }\n",
        );
    }
    fs::write(
        root.join("fastgate.toml"),
        "[target.all]\nrunner = 'rust'\nlib = true\nbudget = '60s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["all"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["all"], &[]);
    assert_eq!(rc2, 0, "{r2}");

    // Ordinary edit of test-only module recompiles only `mathlib (test lib)` and never flags l1/l2.
    fs::write(
        project.sample.dir.path().join("mathlib/src/tests.rs"),
        "#[test] fn t() { assert_eq!(1, 1); }\n",
    )
    .unwrap();
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["all"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert!(
        target_entry(&r3, "all")["stale_build_guard"].is_null(),
        "editing src/tests.rs must not trigger stale_build_guard: {r3}"
    );
}

#[test]
fn gitignored_generated_folder_and_file_settle_with_zero_compiles() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(
        root.join(".gitignore"),
        "/target\n/mathlib/src/gen/\n/mathlib/src/v.rs\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("mathlib/src/gen")).unwrap();
    fs::write(
        root.join("mathlib/src/gen/a.rs"),
        "pub fn a() -> i32 { 1 }\n",
    )
    .unwrap();
    fs::write(root.join("mathlib/src/v.rs"), "pub fn b() -> i32 { 2 }\n").unwrap();
    write_crate(
        root,
        "mathlib",
        "",
        "include!(\"gen/a.rs\");\ninclude!(\"v.rs\");\npub fn value() -> i32 { a() + b() }\n",
    );
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn ok() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '60s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1 discovers gitignored inputs; by Run 3 (even with no 2s sleep) compiles drop to 0.
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc3, 0, "{r3}");
    assert_eq!(
        count_compiles(target_entry(&r3, "leaf")),
        0,
        "unchanged rerun must compile 0 units: {r3}"
    );
    assert!(
        target_entry(&r3, "leaf")["stale_build_guard"].is_null(),
        "settled run must have no guard report: {r3}"
    );
}

#[test]
fn build_script_generated_gitignored_folder_records_on_first_call() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n/mathlib/src/gen/\n").unwrap();
    write_crate(root, "mathlib", "", "include!(\"gen/v.rs\");\n");
    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() {\n\
            println!(\"cargo::rerun-if-changed=build.rs\");\n\
            std::fs::create_dir_all(\"src/gen\").unwrap();\n\
            if !std::path::Path::new(\"src/gen/v.rs\").exists() {\n\
                std::fs::write(\"src/gen/v.rs\", \"pub fn value() -> i32 { 3 }\\n\").unwrap();\n\
            }\n\
        }\n",
    )
    .unwrap();
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn ok() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '60s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1 runs build.rs to generate src/gen/v.rs and records mathlib right away.
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    // Run 2 must compile nothing at all.
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert_eq!(
        count_compiles(target_entry(&r2, "leaf")),
        0,
        "second run must compile 0 units when build script generated the folder: {r2}"
    );
}

#[test]
fn cargo_config_rustc_and_rustc_wrapper_changes_are_caught() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let tools = tempfile::tempdir().unwrap();
    let which_file = tools.path().join("which");
    let rustc_script = tools.path().join("rustc-proxy");
    let wrapper_script = tools.path().join("wrapper");

    fs::write(&which_file, "mode=one\n").unwrap();
    fs::write(
        &rustc_script,
        format!(
            "#!/bin/sh\n. '{}'\nif [ \"$1\" = -vV ]; then\n  rustc -vV\n  echo \"proxy-mode: $mode\"\n  exit 0\nfi\nif [ \"$mode\" = two ]; then\n  exec rustc --cfg proxy_fail \"$@\"\nfi\nexec rustc \"$@\"\n",
            which_file.display()
        ),
    )
    .unwrap();
    make_executable(&rustc_script);

    fs::write(&wrapper_script, "#!/bin/sh\nexec \"$@\"\n").unwrap();
    make_executable(&wrapper_script);

    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        format!(
            "[build]\nrustc = '{}'\nrustc-wrapper = '{}'\n",
            rustc_script.display(),
            wrapper_script.display()
        ),
    )
    .unwrap();
    write_crate(
        root,
        "mathlib",
        "[lints.rust]\nunexpected_cfgs = 'allow'\n",
        "pub fn value() -> i32 { if cfg!(proxy_fail) { 4 } else { 3 } }\n",
    );
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test] fn ok() { assert_eq!(mathlib::value(), 3); }\n",
    );
    fs::write(
        root.join("fastgate.toml"),
        "[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '60s'\n",
    )
    .unwrap();
    commit_workspace(root);
    let project = Project::new(sample);

    // Run 1 records using `.cargo/config.toml`'s rustc & wrapper; Run 2 compiles nothing.
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc1, 0, "{r1}");
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc2, 0, "{r2}");
    assert_eq!(count_compiles(target_entry(&r2, "leaf")), 0, "{r2}");

    // Flip the compiler behind `.cargo/config.toml`'s rustc script: must catch and fail!
    fs::write(&which_file, "mode=two\n").unwrap();
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(
        rc3, 1,
        "compiler swap behind .cargo/config.toml rustc must fail: {r3}"
    );
    assert!(
        target_entry(&r3, "leaf")["stale_build_guard"].is_object(),
        "expected stale_build_guard to fire: {r3}"
    );

    // Restore compiler mode to passing, warm up, then modify the wrapper script's identity.
    fs::write(&which_file, "mode=one\n").unwrap();
    let (rc4, r4) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc4, 0, "{r4}");
    fs::write(
        &wrapper_script,
        "#!/bin/sh\n# changed wrapper\nexec \"$@\"\n",
    )
    .unwrap();
    let (rc5, r5) = run_targets(&project, &["--no-cache"], &["leaf"], &[]);
    assert_eq!(rc5, 0, "{r5}");
    assert!(
        target_entry(&r5, "leaf")["stale_build_guard"].is_object(),
        "wrapper identity change must trigger stale_build_guard: {r5}"
    );
}

#[test]
fn separate_builds_in_one_folder_under_retry_lock_never_hit_exit_3() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['m1', 'm2', 'l1', 'l2', 'l3', 'l4']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n").unwrap();
    write_crate(root, "m1", "", PASSING_LIB);
    write_crate(root, "m2", "", PASSING_LIB);
    let mut cfg = String::from("[rust]\ntest.build-once = false\n");
    for leaf in ["l1", "l2", "l3", "l4"] {
        write_crate(
            root,
            leaf,
            "[dependencies]\nm1 = { path = '../m1' }\nm2 = { path = '../m2' }\n",
            "#[test] fn ok() { assert_eq!(m1::value() + m2::value(), 6); }\n",
        );
        cfg.push_str(&format!(
            "[target.{leaf}]\nrunner = 'rust'\npackages = ['{leaf}']\nlib = true\nbudget = '60s'\n"
        ));
    }
    fs::write(root.join("fastgate.toml"), cfg).unwrap();
    commit_workspace(root);
    let project = Project::new(sample);
    let targets = ["l1", "l2", "l3", "l4"];

    let (rc0, r0) = run_targets(&project, &["--no-cache", "--no-fail-fast"], &targets, &[]);
    assert_eq!(rc0, 0, "{r0}");

    for round in 0..4 {
        let content = if round % 2 == 0 {
            FAILING_LIB
        } else {
            PASSING_LIB
        };
        let want_rc = if round % 2 == 0 { 1 } else { 0 };
        write_with_restored_mtime(&project.sample.dir.path().join("m1/src/lib.rs"), content);
        write_with_restored_mtime(&project.sample.dir.path().join("m2/src/lib.rs"), content);
        let (rc, report) = run_targets(&project, &["--no-cache", "--no-fail-fast"], &targets, &[]);
        assert_eq!(
            rc, want_rc,
            "round {round} must exit {want_rc} (never exit 3 or wrong pass): {report}"
        );
    }
}

#[test]
fn profile_config_flips_and_incremental_env_agree_with_guard_and_single_rustc_vv() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let tools = tempfile::tempdir().unwrap();
    let vv_log = tools.path().join("rustc-vv.log");
    let rustc_shim = tools.path().join("rustc-shim");
    fs::write(
        &rustc_shim,
        format!(
            "#!/bin/sh\nif [ \"$1\" = -vV ]; then\n  parent=$(cat /proc/$PPID/comm 2>/dev/null || echo unknown)\n  echo \"$parent\" >> '{}'\nfi\nexec rustc \"$@\"\n",
            vv_log.display()
        ),
    )
    .unwrap();
    make_executable(&rustc_shim);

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
        "#[test] fn ok() { assert_eq!(mathlib::value(), 3); }\n",
    );
    let write_cfg = |dir: &Path, profile_block: &str| {
        fs::write(
            dir.join("fastgate.toml"),
            format!(
                "{profile_block}\n[target.leaf]\nrunner = 'rust'\npackages = ['leaf']\nlib = true\nbudget = '60s'\n"
            ),
        )
        .unwrap();
    };
    let cfg_debug0 = "[rust.test.profile]\ndebug = 0\nincremental = false\n[rust.test.profile.dependencies]\nopt-level = 1\n";
    let cfg_debug_proj = "[rust.test.profile]\ndebug = \"project\"\nincremental = false\n[rust.test.profile.dependencies]\nopt-level = 1\n";
    write_cfg(root, cfg_debug0);
    commit_workspace(root);
    let project = Project::new(sample);
    let rustc_env = rustc_shim.to_string_lossy().into_owned();
    let env = [("RUSTC", rustc_env.as_str())];

    let fg_vv = |log: &Path| {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains("fastgate"))
            .count()
    };

    // Run 1 (debug = 0, dependencies opt-level = 1): host_triple + guard share one rustc -vV.
    let _ = fs::remove_file(&vv_log);
    let (rc1, r1) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc1, 0, "{r1}");
    assert_eq!(fg_vv(&vv_log), 1, "expected 1 fastgate rustc -vV on Run 1");
    assert!(
        target_entry(&r1, "leaf")["stale_build_guard"].is_null(),
        "{r1}"
    );

    // Run 2 (flip to debug = "project"): Cargo rebuilds for the new profile; guard records cleanly.
    write_cfg(project.sample.dir.path(), cfg_debug_proj);
    let (rc2, r2) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc2, 0, "{r2}");
    assert!(count_compiles(target_entry(&r2, "leaf")) > 0, "{r2}");
    assert!(
        target_entry(&r2, "leaf")["stale_build_guard"].is_null(),
        "{r2}"
    );

    // Run 3 (flip back to debug = 0): Cargo reuses debug=0 units; guard must NOT rebuild them.
    write_cfg(project.sample.dir.path(), cfg_debug0);
    let _ = fs::remove_file(&vv_log);
    let (rc3, r3) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc3, 0, "{r3}");
    assert_eq!(count_compiles(target_entry(&r3, "leaf")), 0, "{r3}");
    assert!(
        target_entry(&r3, "leaf")["stale_build_guard"].is_null(),
        "{r3}"
    );
    assert_eq!(fg_vv(&vv_log), 1, "expected 1 fastgate rustc -vV on Run 3");

    // Restored-mtime edit under debug=0 + incremental=false is still caught by the guard.
    write_with_restored_mtime(
        &project.sample.dir.path().join("mathlib/src/lib.rs"),
        FAILING_LIB,
    );
    let (rc4, r4) = run_targets(&project, &["--no-cache"], &["leaf"], &env);
    assert_eq!(rc4, 1, "stale edit under test profile must fail: {r4}");
    assert_eq!(
        target_entry(&r4, "leaf")["stale_build_guard"]["retried"],
        Value::Bool(true),
        "{r4}"
    );
}

fn count_compiles(target: &Value) -> usize {
    target["log"]
        .as_str()
        .and_then(|p| fs::read_to_string(p).ok())
        .map_or(0, |text| text.matches("Compiling ").count())
}

fn make_executable(path: &Path) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o700);
    fs::set_permissions(path, perms).unwrap();
}
