//! Shared `cargo metadata`, and pass-key edge inputs (files outside
//! package folders, declared ignored files, and targets edited behind symlinks).

use super::{Checkout, DECLARED, USES_MATHLIB, check_edit_is_not_stored, two_targets};
use crate::common::cargo::write_crate;
use crate::common::write;

/// The metadata questions of one run of `crates/leaf`, whose test is `leaf`, and then
/// `crates/leaf2`, in a workspace with `members`.
fn metadata_questions(members: &str, leaf: &str) -> Vec<String> {
    let checkout = Checkout::new(&two_targets(""), &[], |root| {
        let manifest = format!("[workspace]\nresolver = '3'\nmembers = [{members}]\n");
        write(root, "Cargo.toml", &manifest);
        write_crate(root, "crates/leaf", "", leaf);
        write_crate(root, "crates/leaf2", "", "#[test]\nfn witness() {}\n");
    });
    checkout.run(&["leaf", "leaf2", "--no-cache"]);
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

#[test]
fn included_file_outside_package_warns_stores_no_pass_and_next_run_fails() {
    check_edit_is_not_stored(
        &format!("{}reads = ['shared/val.in']\n", two_targets(DECLARED)),
        |root| {
            write(root, "shared/val.in", "3\n");
            write(root, "mathlib/src/lib.rs", &parses("../../shared/val.in"));
        },
        r#"std::fs::write(root.join("shared/val.in"), "4\n").unwrap();"#,
    );
}

#[test]
fn include_ignored_file_warns_stores_no_pass_and_next_run_fails() {
    let leaf2 = "reads = ['generated/**']\n";
    check_edit_is_not_stored(
        &format!("{}{leaf2}", two_targets(DECLARED)),
        |root| {
            write(root, ".gitignore", "/target\n/generated/\n");
            write(root, ".fastignore", "!/generated/**\n");
            write(root, "generated/val.in", "3\n");
            write(
                root,
                "mathlib/src/lib.rs",
                &parses("../../generated/val.in"),
            );
        },
        r#"std::fs::write(root.join("generated/val.in"), "4\n").unwrap();"#,
    );
}

#[cfg(unix)]
#[test]
fn file_behind_symlink_warns_stores_no_pass_and_next_run_fails() {
    check_edit_is_not_stored(
        &two_targets(DECLARED),
        |root| {
            write(root, ".gitignore", "/target\n/ignored_store/\n");
            write(root, "ignored_store/val.in", "3\n");
            write(root, "mathlib/src/lib.rs", &parses("linked.in"));
            let link = root.join("mathlib/src/linked.in");
            std::os::unix::fs::symlink("../../ignored_store/val.in", link).expect("symlink");
        },
        r#"std::fs::write(root.join("ignored_store/val.in"), "4\n").unwrap();"#,
    );
}

/// A library whose value is the number in the file at `path`.
fn parses(path: &str) -> String {
    format!("pub fn value() -> i32 {{ include_str!(\"{path}\").trim().parse().unwrap() }}\n")
}

#[test]
fn protected_ignored_shared_build_change_never_names_the_input() {
    let config = format!("{}reads = ['generated/**']\n", two_targets(DECLARED));
    let edit = super::leaf_test_running_once(
        r#"std::fs::write(root.join("generated/private-value-432.in"), "4\n").unwrap();"#,
    );
    let checkout = Checkout::new(
        &config,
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
    );
    let (report, exit) =
        checkout.run_env(&["leaf", "leaf2"], &[("GITHUB_TOKEN", "private-value-432")]);
    assert_eq!(exit, 0);
    super::assert_one_stale_warning(&report, &["leaf2"]);
    let warning = super::stale_cause(&report);
    assert!(
        !warning.contains("private-value-432") && !warning.contains(".in"),
        "{warning}"
    );
}
