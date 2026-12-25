//! Shared `cargo metadata`, and a declared ignored file whose name is protected.

use super::{Checkout, LEAVES, USES_MATHLIB, two_groups};
use crate::common::cargo::write_crate;
use crate::common::write;

/// The metadata questions of one run of `crates/leaf`, whose test is `leaf`, and then
/// `crates/leaf2`, in a workspace with `members`.
fn metadata_questions(members: &str, leaf: &str) -> Vec<String> {
    let checkout = Checkout::new(&two_groups(""), &[], |root| {
        let manifest = format!("[workspace]\nresolver = '3'\nmembers = [{members}]\n");
        write(root, "Cargo.toml", &manifest);
        write_crate(root, "crates/leaf", "", leaf);
        write_crate(root, "crates/leaf2", "", "#[test]\nfn witness() {}\n");
    })
    .one_thread();
    checkout.run(&["rust.leaf", "rust.leaf2", "--no-cache"]);
    checkout.metadata()
}

#[test]
fn shared_metadata_reasks_after_new_member_folder_or_changed_lockfile() {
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
    let asked = metadata_questions("'crates/*'", add_member);
    assert_eq!(
        asked.len(),
        2,
        "shared cargo metadata must not be reused across glob workspace members: {asked:?}"
    );
    let corrupt_lock = r#"#[test]
fn witness() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    std::fs::write(root.join("Cargo.lock"), "not valid toml [[[\n").unwrap();
}
"#;
    let asked = metadata_questions("'crates/leaf', 'crates/leaf2'", corrupt_lock);
    assert_eq!(
        asked.len(),
        2,
        "shared cargo metadata must not be reused after Cargo.lock changed: {asked:?}"
    );
}

/// A library whose value is the number in the file at `path`.
fn parses(path: &str) -> String {
    format!("pub fn value() -> i32 {{ include_str!(\"{path}\").trim().parse().unwrap() }}\n")
}

#[test]
fn protected_ignored_shared_build_change_never_names_the_input() {
    let groups = two_groups(", reads: [generated/**]");
    let edit = super::leaf_test_running_once(
        r#"std::fs::write(root.join("generated/private-value-432.in"), "4\n").unwrap();"#,
    );
    let checkout = Checkout::new(
        &groups,
        &[
            (
                "mathlib",
                "",
                &parses("../../generated/private-value-432.in"),
            ),
            ("leaf", USES_MATHLIB, &edit),
            ("leaf2", USES_MATHLIB, super::LEAF2_ASSERT_3),
        ],
        |root| {
            write(root, ".gitignore", "/target\n/generated/\n");
            write(root, ".fastignore", "!/generated/**\n");
            write(root, "generated/private-value-432.in", "3\n");
        },
    )
    .one_thread();
    let (report, exit) = checkout.run_env(&LEAVES, &[("GITHUB_TOKEN", "private-value-432")]);
    assert_eq!(exit, 0);
    super::assert_one_stale_warning(&report, &["rust.leaf2"]);
    let warning = super::stale_cause(&report);
    assert!(
        !warning.contains("private-value-432") && !warning.contains(".in"),
        "{warning}"
    );
}
