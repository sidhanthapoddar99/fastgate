//! Streaming early cases, shared `cargo metadata`, and pass-key edge inputs (files outside
//! package folders, declared ignored files, and targets edited behind symlinks).

use super::{Checkout, DECLARED, USES_MATHLIB, check_edit_is_not_stored, targets, two_targets};
use crate::common::cargo::write_crate;
use crate::common::{target, write};

#[test]
fn streaming_early_case_never_stores_stale_pass_after_edit() {
    let names = ["leaf", "leaf2", "trailer"];
    let config = format!(
        "[share]\ncpu = '2'\n\
         [boundary.leaves]\npaths = ['leaf/**', 'leaf2/**', 'mathlib/**', 'Cargo.*']\n\
         [boundary.last]\npaths = ['trailer/**', 'Cargo.*']\n{}{}",
        targets(&names[..2], &format!("boundary = 'leaves'\n{DECLARED}")),
        targets(&names[2..], &format!("boundary = 'last'\n{DECLARED}")),
    );
    let [leaf, leaf2] = ["leaf", "leaf2"].map(|name| {
        format!(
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
        )
    });
    let crates = [
        ("mathlib", "", "pub fn marker() -> i32 { 1 }\n"),
        ("leaf", USES_MATHLIB, &*leaf),
        ("leaf2", USES_MATHLIB, &*leaf2),
        ("trailer", "", "#[test]\nfn witness() {}\n"),
    ];
    let build = r#"fn main() {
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
"#;
    let checkout = Checkout::new(&config, &crates, |root| {
        write(root, "mathlib/data.txt", "good\n");
        write(root, "trailer/build.rs", build);
    });

    // Both cases start beside the build, so each of the two threads funds a job and a case.
    let memory = [
        crate::common::FIXED_QUEUE,
        ("FG_TEST_THREAD_MEMORY_MIB", "3584"),
    ];
    let (doc, exit) = checkout.run_env(&names, &memory);
    let edited = "target/.fastgate-stream-edit-done";
    assert!(
        checkout.sample.dir.path().join(edited).exists(),
        "test setup did not trigger early streaming cases during build: {doc}"
    );
    assert_eq!(exit, 0, "first run keeps tests' own result: {doc}");
    assert_eq!(
        checkout.builds().len(),
        1,
        "first run must not rebuild Cargo mid-run"
    );
    // Both leaf and leaf2 started before trailer edited data.txt, so their own before != after
    // refuses storage without emitting FG6034.
    super::assert_no_stale_warning(&doc);
    let (again, code) = checkout.run_env(&names, &memory);
    assert_eq!(
        code, 1,
        "follow-up run must fail and never reuse a false pass: {again}"
    );
    for name in ["leaf", "leaf2"] {
        assert_eq!(
            target(&again, name)["status"],
            "failed",
            "{name} must fail on follow-up run: {again}"
        );
    }
}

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
