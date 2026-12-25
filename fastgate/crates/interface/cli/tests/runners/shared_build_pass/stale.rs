//! A check that used another check's shared Cargo build during a run never rebuilds because of an
//! edit; instead it stores its pass only when its inputs at worker start match the coordinator's
//! starting snapshot and the builder's compiler matches. Otherwise it stores no pass and the run
//! emits one warning naming the affected checks.

use super::{
    Checkout, FAIL_4, LEAF2_ASSERT_3, LEAVES, PASS_3, USES_MATHLIB, WARNING_CODE, groups,
    leaf_test_running_once, stale_cause, two_crates, two_groups,
};
use crate::common::{target, write};

const EDIT_MATHLIB: &str =
    r#"std::fs::write(root.join("mathlib/src/lib.rs"), "pub fn value() -> i32 { 4 }\n").unwrap();"#;

#[test]
fn queued_check_warns_stores_no_pass_and_next_run_fails() {
    let leaf = leaf_test_running_once(EDIT_MATHLIB);
    let checkout = Checkout::two_leaves("", &leaf, LEAF2_ASSERT_3).one_thread();
    let first = checkout.run(&["rust.leaf", "rust.leaf2", "--why"]);
    checkout.assert_not_stored(&LEAVES, &first);
    let doc = first.0;
    let why = target(&doc, "rust.leaf2")["cache"]["why"]
        .as_str()
        .unwrap_or("");
    assert!(
        why.contains("files changed") && !why.contains("compiler"),
        "file edit must report files changed, not compiler: {doc}"
    );
    let cause = stale_cause(&doc);
    assert!(
        cause.contains("files changed") && !cause.contains("compiler"),
        "file edit FG6034 must say files changed, not compiler: {cause}"
    );
}

#[test]
fn warning_appears_once_in_plain_text_and_names_all_affected_checks() {
    let names = ["rust.leaf", "rust.leaf2", "rust.leaf3"];
    let groups = groups(&["leaf", "leaf2", "leaf3"], "");
    let leaf = leaf_test_running_once(EDIT_MATHLIB);
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, &*leaf),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
        ("leaf3", USES_MATHLIB, LEAF2_ASSERT_3),
    ];
    let checkout = Checkout::new(&groups, &crates, |_| {}).one_thread();
    let (exit, out, err) = checkout.run_text(&names);
    assert_eq!(
        exit, 0,
        "text run keeps tests' exit code: out={out}\nstderr={err}"
    );
    let combined = format!("{out}\n{err}");
    assert_eq!(
        combined.matches(WARNING_CODE).count(),
        1,
        "expected exactly one {WARNING_CODE} warning in text mode:\nstdout={out}\nstderr={err}"
    );
    assert!(
        combined.contains("rust.leaf2") && combined.contains("rust.leaf3"),
        "text warning must name both affected checks:\nstdout={out}\nstderr={err}"
    );
    let (second_doc, second_exit) = checkout.run(&names);
    assert_eq!(second_exit, 1, "follow-up run must fail: {second_doc}");
    for name in ["rust.leaf2", "rust.leaf3"] {
        let row = target(&second_doc, name);
        assert_eq!(row["status"], "failed", "{second_doc}");
        assert!(row["reused"].is_null(), "{second_doc}");
    }
}

#[test]
fn target_after_step_stores_no_pass_and_next_run_fails() {
    let prep = "run: [sh, -c, ': > prep.out']\nreads: ['Cargo.toml']\nwrites: ['prep.out']\n";
    let groups = two_groups(", recipes: [prep]");
    let leaf = leaf_test_running_once(EDIT_MATHLIB);
    let checkout = Checkout::with_recipes(
        &[("recipes/prep.yaml", prep)],
        &groups,
        &two_crates(&leaf, LEAF2_ASSERT_3),
        |root| write(root, ".gitignore", "/target\n/prep.out\n"),
    );

    let (doc, exit) = checkout.run(&LEAVES);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(checkout.builds().len(), 1, "{doc}");
    // The shared recipe ends before both consumers start. `leaf` edits `mathlib` in its own test,
    // so it never stores a pass. `leaf2` runs beside it and may build, test and store its pass
    // before the edit, keyed on the `mathlib` it built; that pass matches no later checkout.
    let why = target(&doc, "rust.leaf")["cache"]["why"].as_str().unwrap();
    assert!(!why.contains("was stored"), "{doc}");
    let (second_doc, second_exit) = checkout.run(&LEAVES);
    assert_eq!(
        second_exit, 1,
        "follow-up run of leaf2 must rebuild and fail: {second_doc}"
    );
    for name in LEAVES {
        let row = target(&second_doc, name);
        assert_eq!(row["status"], "failed", "{second_doc}");
        assert!(row["reused"].is_null(), "{second_doc}");
    }
}

#[test]
fn edit_during_cargo_build_warns_stores_no_pass_and_next_run_fails() {
    let groups = groups(&["leaf", "leaf2", "trailer"], "");
    let crates = [
        ("mathlib", "", PASS_3),
        ("leaf", USES_MATHLIB, LEAF2_ASSERT_3),
        ("leaf2", USES_MATHLIB, LEAF2_ASSERT_3),
        (
            "trailer",
            "[build-dependencies]\nmathlib = { path = '../mathlib' }\n",
            "#[test]\nfn witness() {}\n",
        ),
    ];
    let build = format!(
        r#"fn main() {{
    assert_eq!(mathlib::value(), 3);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let once = root.join("target/.fastgate-midbuild-edit");
    if !once.exists() {{
        let _ = std::fs::create_dir_all(once.parent().unwrap());
        std::fs::write(&once, "1").unwrap();
        std::fs::write(root.join("mathlib/src/lib.rs"), {FAIL_4:?}).unwrap();
    }}
}}
"#
    );
    let checkout = Checkout::new(&groups, &crates, |root| {
        write(root, "trailer/build.rs", &build);
    })
    .one_thread();
    let names = ["rust.leaf", "rust.leaf2", "rust.trailer"];
    checkout.assert_not_stored(&names, &checkout.run(&names));
}

#[test]
fn new_file_before_second_check_stores_no_pass_and_next_run_fails() {
    let leaf = leaf_test_running_once(
        r##"
        let tests = root.join("leaf2/tests");
        std::fs::create_dir_all(&tests).unwrap();
        std::fs::write(tests.join("added.rs"), "#[test]\nfn added_fails() { panic!(\"added\"); }\n").unwrap();
        "##,
    );
    let every_program = "leaf: { packages: [leaf] }\nleaf2: { packages: [leaf2] }\n";
    let crates = two_crates(&leaf, LEAF2_ASSERT_3);
    let checkout = Checkout::new(every_program, &crates, |_| {}).one_thread();
    let first = checkout.run(&LEAVES);
    checkout.assert_not_stored(&LEAVES, &first);
    // The file is a new test target, so the check of the target list refuses the pass before the
    // check of the shared build would.
    let why = target(&first.0, "rust.leaf2")["cache"]["why"].to_string();
    assert!(why.contains("their test targets changed"), "{}", first.0);
}
