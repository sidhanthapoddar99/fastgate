//! Loss guards and no-rebuild checks:
//! - a run whose tests write files into the checkout makes the exact same number of Cargo calls as
//!   on main (one group build, zero rebuilds)
//! - an unchanged run still reuses all targets
//! - a fresh 17-target run with no edit still stores all 17 passes

use super::{
    Checkout, DECLARED, LEAF2_ASSERT_3, PASS_3, USES_MATHLIB, assert_no_stale_warning, stale_cause,
    targets, two_targets,
};
use crate::common::{Sample, target, write_script};

#[test]
fn tests_writing_into_checkout_make_exact_same_cargo_calls_as_main() {
    let leaf_rs = r#"#[test]
fn writes_to_checkout() {
    assert_eq!(mathlib::value(), 3);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    std::fs::write(root.join("scratch-artifact.txt"), "written by test\n").unwrap();
}
"#;
    let checkout = Checkout::two_leaves(&two_targets(DECLARED), leaf_rs, LEAF2_ASSERT_3);
    let (doc, exit) = checkout.run(&["leaf", "leaf2"]);
    assert_eq!(exit, 0, "{doc}");
    let builds = checkout.builds();
    assert_eq!(
        builds.len(),
        1,
        "writing files into the checkout must never trigger a second Cargo build: {builds:?}"
    );
    assert_no_stale_warning(&doc);
}

#[test]
fn fresh_seventeen_target_run_stores_all_passes_and_unchanged_run_reuses_all() {
    let names: Vec<String> = (1..=17).map(|i| format!("t{i:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut crates = vec![("mathlib", "", PASS_3)];
    crates.extend(
        names
            .iter()
            .map(|name| (*name, USES_MATHLIB, LEAF2_ASSERT_3)),
    );
    let checkout = Checkout::new(&targets(&names, DECLARED), &crates, |_| {});
    let args = [&["--why"], &*names].concat();

    let (first_doc, first_exit) = checkout.run(&args);
    assert_eq!(first_exit, 0, "{first_doc}");
    let builds = checkout.builds();
    assert_eq!(
        builds.len(),
        1,
        "17-target fresh run must make one group Cargo build: {builds:?}"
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

    let (second_doc, second_exit) = checkout.run(&args);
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
    assert_fully_reused_run(checkout.sample, &["t01", "t02", "t03"]);
}

fn assert_fully_reused_run(sample: Sample, targets: &[&str]) {
    let root = sample.dir.path().to_owned();
    let checkout = Checkout::at(sample, root);
    for _ in 0..5 {
        let before = checkout.builds().len();
        let (doc, exit) = checkout.run(targets);
        assert_eq!(exit, 0, "{doc}");
        if doc["width"].as_u64() == Some(0) {
            assert_eq!(checkout.builds().len(), before, "{doc}");
            for name in targets {
                assert!(target(&doc, name)["reused"].is_object(), "{doc}");
            }
            return;
        }
    }
    panic!("unchanged run must reuse all targets: {targets:?}");
}

/// A `rustc` in `checkout`'s tools whose version report names another commit, `label`, whenever
/// the shell test `when` holds for `$n`, the number of the call.
fn reporting_rustc(checkout: &Checkout, when: &str, label: &str) -> String {
    let counter = checkout.tools.path().join("rustc-vv-count");
    let counter = counter.display();
    let real = std::process::Command::new("rustup")
        .args(["which", "rustc"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_else(|| "rustc".to_owned());
    let wrapper = checkout.tools.path().join("rustc");
    write_script(
        &wrapper,
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = -vV ]; then\n\
                 n=0\n\
                 if [ -f '{counter}' ]; then n=$(cat '{counter}'); fi\n\
                 n=$((n + 1))\n\
                 echo \"$n\" > '{counter}'\n\
                 out=$('{real}' -vV)\n\
                 if [ {when} ]; then\n\
                     printf '%s\\ncommit-hash: {label}\\n' \"$out\"\n\
                 else\n\
                     printf '%s\\n' \"$out\"\n\
                 fi\n\
                 exit 0\n\
             fi\n\
             exec '{real}' \"$@\"\n"
        ),
    );
    wrapper.to_str().expect("a UTF-8 path").to_owned()
}

#[test]
fn compiler_swapped_for_builder_and_restored_warns_and_stores_no_pass() {
    let checkout = Checkout::two_leaves(&two_targets(DECLARED), LEAF2_ASSERT_3, LEAF2_ASSERT_3);
    // Call 1 (coordinator) sees normal `rustc -vV`; call 2 (builder's before snapshot) sees a
    // different compiler report; call 3+ (builder's after and leaf2's before/after) sees normal
    // `rustc -vV` again so leaf2's before snapshot matches the coordinator's digest.
    let rustc = reporting_rustc(&checkout, "\"$n\" = 2", "swapped-builder");
    let env = [("RUSTC", rustc.as_str())];

    let (doc, exit) = checkout.run_env(&["leaf", "leaf2", "--why"], &env);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "{doc}");
    assert_only_the_compiler_changed(&doc);

    // Follow-up run must not reuse any pass for leaf2.
    let (second_doc, second_exit) = checkout.run_env(&["leaf", "leaf2"], &env);
    assert_eq!(second_exit, 0, "{second_doc}");
    assert!(
        target(&second_doc, "leaf2")["reused"].is_null(),
        "leaf2 must not reuse a pass from a swapped-compiler build: {second_doc}"
    );
}

#[test]
fn toolchain_changed_after_coordinator_warns_compiler_never_files() {
    let checkout = Checkout::two_leaves(&two_targets(DECLARED), LEAF2_ASSERT_3, LEAF2_ASSERT_3);
    // Call 1 (coordinator) sees normal `rustc -vV`; every worker call (2+) sees a different
    // compiler report, so leaf2's before == after while differing from the coordinator's toolchain
    // facts and with zero file changes.
    let rustc = reporting_rustc(&checkout, "\"$n\" -ge 2", "moved-after-coordinator");

    let words = ["leaf", "leaf2", "--why"];
    let (doc, exit) = checkout.run_env(&words, &[("RUSTC", &rustc)]);
    assert_eq!(exit, 0, "{doc}");
    assert_only_the_compiler_changed(&doc);
    let home = checkout.sample.home.path().join("fastgate");
    let reader = fastgate_analytics::timings::open_reader_at(&home)
        .expect("the history opens")
        .expect("a history");
    let edited: String = reader
        .connection()
        .query_row("SELECT edited FROM command_run", [], |row| row.get(0))
        .expect("the history says the result is for another build");
    assert!(edited.starts_with("The compiler changed"), "{edited}");
    assert!(edited.ends_with("before the change."), "{edited}");
}

/// Checks that `leaf2`'s own note and the run's one warning blame the compiler, never a file.
fn assert_only_the_compiler_changed(doc: &serde_json::Value) {
    super::assert_one_stale_warning(doc, &["leaf2"]);
    let why = target(doc, "leaf2")["cache"]["why"].as_str().unwrap_or("");
    assert!(
        why.contains("compiler changed") && !why.contains("files"),
        "expected compiler-changed cache note (never files) for leaf2: {doc}"
    );
    let cause = stale_cause(doc);
    assert!(
        cause.contains("compiler changed") && !cause.contains("files"),
        "compiler-only FG6034 must say compiler changed, never files: {cause}"
    );
}
