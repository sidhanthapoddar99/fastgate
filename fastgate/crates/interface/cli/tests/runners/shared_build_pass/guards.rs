//! Loss guards and no-rebuild checks:
//! - a run whose tests write files into the checkout makes the exact same number of Cargo calls as
//!   on main (one group build, zero rebuilds)
//! - an unchanged run still reuses all targets
//! - a fresh 17-target run with no edit still stores all 17 passes

use super::{
    LEAF2_ASSERT_3, PASS_3, assert_no_stale_warning, finish_workspace, run, two_leaf_workspace,
    write_crate,
};
use crate::common::Sample;
use crate::runners::rust_group::{calls, recording, target};
use std::fs;

#[test]
fn tests_writing_into_checkout_make_exact_same_cargo_calls_as_main() {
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
    let leaf_rs = r#"#[test]
fn writes_to_checkout() {
    assert_eq!(mathlib::value(), 3);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    std::fs::write(root.join("scratch-artifact.txt"), "written by test\n").unwrap();
}
"#;
    let sample = two_leaf_workspace(config, leaf_rs, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());

    let (doc, exit) = run(&sample, &["leaf", "leaf2"], &path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        calls(tools.path()).len(),
        1,
        "writing files into the checkout must never trigger a second Cargo build: {:?}",
        calls(tools.path())
    );
    assert_no_stale_warning(&doc);
}

#[test]
fn fresh_seventeen_target_run_stores_all_passes_and_unchanged_run_reuses_all() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let names: Vec<String> = (1..=17).map(|i| format!("t{i:02}")).collect();
    let mut members = vec!["'mathlib'".to_owned()];
    let mut config = String::new();
    write_crate(root, "mathlib", "", PASS_3);
    for name in &names {
        members.push(format!("'{name}'"));
        config.push_str(&format!(
            "[target.{name}]\nrunner = 'rust'\npackages = ['{name}']\nlib = true\n\
             cache-inputs = 'declared'\n"
        ));
        write_crate(
            root,
            name,
            "[dependencies]\nmathlib = { path = '../mathlib' }\n",
            LEAF2_ASSERT_3,
        );
    }
    fs::write(root.join("fastgate.toml"), config).expect("config");
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\nresolver = '3'\nmembers = [{}]\n",
            members.join(", ")
        ),
    )
    .expect("workspace");
    finish_workspace(root);

    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let arg_refs: Vec<&str> = names.iter().map(String::as_str).collect();

    let mut first_args = vec!["--why"];
    first_args.extend_from_slice(&arg_refs);
    let (first_doc, first_exit) = run(&sample, &first_args, &path);
    assert_eq!(first_exit, 0, "{first_doc}");
    assert_eq!(
        calls(tools.path()).len(),
        1,
        "17-target fresh run must make one group Cargo build: {:?}",
        calls(tools.path())
    );
    assert_no_stale_warning(&first_doc);
    for name in &names {
        let row = target(&first_doc, name);
        let why = row["cache"]["why"].as_str().unwrap_or("");
        assert!(
            why.contains("a verified pass was stored"),
            "fresh 17-target run must store pass for `{name}`: {row}"
        );
    }

    let (second_doc, second_exit) = run(&sample, &first_args, &path);
    assert_eq!(second_exit, 0, "{second_doc}");
    for name in &names {
        let row = target(&second_doc, name);
        let state = row["cache"]["state"].as_str().unwrap_or("");
        assert!(
            matches!(state, "reused" | "sampled"),
            "target `{name}` must match its verified pass on unchanged second run (never miss): {row}"
        );
    }

    // Also pin a fully reused unchanged run with zero Cargo calls.
    assert_fully_reused_run(&sample, &["t01", "t02", "t03"]);
}

fn assert_fully_reused_run(sample: &Sample, targets: &[&str]) {
    let tools = tempfile::tempdir().expect("small tools");
    let path = recording(tools.path());
    for _ in 0..5 {
        let before = calls(tools.path()).len();
        let (doc, exit) = run(sample, targets, &path);
        assert_eq!(exit, 0, "{doc}");
        if doc["width"].as_u64() == Some(0) {
            assert_eq!(calls(tools.path()).len(), before, "{doc}");
            for name in targets {
                assert!(target(&doc, name)["reused"].is_object(), "{doc}");
            }
            return;
        }
    }
    panic!("unchanged run must reuse all targets: {targets:?}");
}

#[cfg(unix)]
#[test]
fn compiler_swapped_for_builder_and_restored_warns_and_stores_no_pass() {
    use std::os::unix::fs::PermissionsExt;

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
    let sample = two_leaf_workspace(config, LEAF2_ASSERT_3, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let base_path = recording(tools.path());
    let counter = tools.path().join("rustc-vv-count");
    let real_rustc = std::process::Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| "rustc".to_owned());
    let wrapper = tools.path().join("rustc");
    // Call 1 (coordinator) sees normal `rustc -vV`; call 2 (builder's before snapshot) sees a
    // different compiler report; call 3+ (builder's after and leaf2's before/after) sees normal
    // `rustc -vV` again so leaf2's before snapshot matches the coordinator's digest.
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = -vV ]; then\n\
                 n=0\n\
                 if [ -f '{counter}' ]; then n=$(cat '{counter}'); fi\n\
                 n=$((n + 1))\n\
                 echo \"$n\" > '{counter}'\n\
                 out=$('{real_rustc}' -vV)\n\
                 if [ \"$n\" = 2 ]; then\n\
                     printf '%s\\ncommit-hash: swapped-builder\\n' \"$out\"\n\
                 else\n\
                     printf '%s\\n' \"$out\"\n\
                 fi\n\
                 exit 0\n\
             fi\n\
             exec '{real_rustc}' \"$@\"\n",
            counter = counter.display(),
            real_rustc = real_rustc,
        ),
    )
    .expect("rustc wrapper");
    let mut perms = fs::metadata(&wrapper).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&wrapper, perms).expect("chmod");

    let run_with_rustc = |words: &[&str]| {
        let args: Vec<&str> = ["run"]
            .into_iter()
            .chain(words.iter().copied())
            .chain(["--json", "--no-fail-fast"])
            .collect();
        let (mut cmd, _rt) = crate::common::fixture::command(
            sample.dir.path(),
            &sample.home.path().join("fastgate"),
        );
        let shared = sample.home.path().join("runtime");
        fs::create_dir_all(&shared).expect("runtime dir");
        let out = cmd
            .env("FASTGATE_PRIVATE_QUEUE", &shared)
            .env("FG_TEST_RUNTIME", crate::common::scratch_runtime(&shared))
            .env("PATH", &base_path)
            .env("RUSTC", &wrapper)
            .args(&args)
            .output()
            .expect("run fastgate");
        let raw = String::from_utf8_lossy(&out.stdout);
        let doc: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|e| {
            panic!(
                "bad json: {e}\nstdout={raw}\nstderr={}",
                crate::common::stderr(&out)
            )
        });
        (doc, crate::common::code(&out))
    };

    let (doc, exit) = run_with_rustc(&["leaf", "leaf2", "--why"]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(calls(tools.path()).len(), 1, "{doc}");
    super::assert_one_stale_warning(&doc, &["leaf2"]);
    let leaf2_why = target(&doc, "leaf2")["cache"]["why"].as_str().unwrap_or("");
    assert!(
        leaf2_why.contains("compiler changed") && !leaf2_why.contains("files"),
        "expected compiler-changed cache note (never files) for leaf2: {doc}"
    );
    assert_compiler_only_warning(&doc);

    // Follow-up run must not reuse any pass for leaf2.
    let (second_doc, second_exit) = run_with_rustc(&["leaf", "leaf2"]);
    assert_eq!(second_exit, 0, "{second_doc}");
    assert!(
        target(&second_doc, "leaf2")["reused"].is_null(),
        "leaf2 must not reuse a pass from a swapped-compiler build: {second_doc}"
    );
}

#[cfg(unix)]
#[test]
fn toolchain_changed_after_coordinator_warns_compiler_never_files() {
    use std::os::unix::fs::PermissionsExt;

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
    let sample = two_leaf_workspace(config, LEAF2_ASSERT_3, LEAF2_ASSERT_3);
    let tools = tempfile::tempdir().expect("tools");
    let base_path = recording(tools.path());
    let counter = tools.path().join("rustc-vv-count");
    let real_rustc = std::process::Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| "rustc".to_owned());
    let wrapper = tools.path().join("rustc");
    // Call 1 (coordinator) sees normal `rustc -vV`; every worker call (2+) sees a different
    // compiler report, so leaf2's before == after while differing from the coordinator's toolchain
    // facts and with zero file changes.
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = -vV ]; then\n\
                 n=0\n\
                 if [ -f '{counter}' ]; then n=$(cat '{counter}'); fi\n\
                 n=$((n + 1))\n\
                 echo \"$n\" > '{counter}'\n\
                 out=$('{real_rustc}' -vV)\n\
                 if [ \"$n\" -ge 2 ]; then\n\
                     printf '%s\\ncommit-hash: moved-after-coordinator\\n' \"$out\"\n\
                 else\n\
                     printf '%s\\n' \"$out\"\n\
                 fi\n\
                 exit 0\n\
             fi\n\
             exec '{real_rustc}' \"$@\"\n",
            counter = counter.display(),
            real_rustc = real_rustc,
        ),
    )
    .expect("rustc wrapper");
    let mut perms = fs::metadata(&wrapper).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&wrapper, perms).expect("chmod");

    let (mut cmd, _rt) =
        crate::common::fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let shared = sample.home.path().join("runtime");
    fs::create_dir_all(&shared).expect("runtime dir");
    let out = cmd
        .env("FASTGATE_PRIVATE_QUEUE", &shared)
        .env("FG_TEST_RUNTIME", crate::common::scratch_runtime(&shared))
        .env("PATH", &base_path)
        .env("RUSTC", &wrapper)
        .args(["run", "leaf", "leaf2", "--why", "--json", "--no-fail-fast"])
        .output()
        .expect("run fastgate");
    assert_eq!(crate::common::code(&out), 0);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid json output");
    super::assert_one_stale_warning(&doc, &["leaf2"]);
    let leaf2_why = target(&doc, "leaf2")["cache"]["why"].as_str().unwrap_or("");
    assert!(
        leaf2_why.contains("compiler changed") && !leaf2_why.contains("files"),
        "toolchain-only change must report compiler changed, never files: {doc}"
    );
    assert_compiler_only_warning(&doc);
    let reader = fastgate_analytics::timings::open_reader_at(&sample.home.path().join("fastgate"))
        .expect("the history opens")
        .expect("a history");
    let edited: String = reader
        .connection()
        .query_row("SELECT edited FROM command_run", [], |row| row.get(0))
        .expect("the history says the result is for another build");
    assert!(edited.starts_with("The compiler changed"), "{edited}");
    assert!(edited.ends_with("before the change."), "{edited}");
}

#[cfg(unix)]
fn assert_compiler_only_warning(doc: &serde_json::Value) {
    let warning = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == super::WARNING_CODE)
        .unwrap();
    let cause = warning["cause"].as_str().unwrap_or("");
    assert!(
        cause.contains("compiler changed") && !cause.contains("files"),
        "compiler-only FG6034 must say compiler changed, never files: {warning}"
    );
}
