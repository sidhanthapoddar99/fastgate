//! A main checkout and linked checkouts can reach the same commit differently.
use super::{CARGO, CHECK, Pair, assert_reused, document, fs, git, own};
use std::path::PathBuf;

/// Follow the checkout's pointer, common directory and branch to its commit.
/// The emitted value is constant so a moved branch must be caught separately.
const ROUTED: &str = r#"
use std::{fs,path::PathBuf};
fn watch(path: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}
fn main() {
    let dot = PathBuf::from(".git");
    let (dir, common) = if dot.is_file() {
        watch(&dot);
        let file = fs::read_to_string(dot).unwrap();
        let dir = PathBuf::from(file.trim().strip_prefix("gitdir: ").unwrap());
        let link = dir.join("commondir");
        watch(&link);
        let common = dir.join(fs::read_to_string(link).unwrap().trim());
        (dir, common)
    } else {
        (dot.clone(), dot)
    };
    watch(&dir.join("HEAD"));
    let head = fs::read_to_string(dir.join("HEAD")).unwrap();
    let branch = head.trim().strip_prefix("ref: ").unwrap();
    let loose = common.join(branch);
    if loose.is_file() {
        watch(&loose);
    } else {
        watch(&common.join("packed-refs"));
    }
"#;

#[test]
fn script_worktrees_follow_git_routing_from_the_main_checkout() {
    let pair = Pair::checkouts(CARGO, ROUTED, "", true, false);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    assert_eq!(pair.project.ran(), 1);
}

#[test]
fn script_worktrees_follow_the_common_directory_and_the_branch() {
    let pair = Pair::checkouts(CARGO, ROUTED, "", false, false);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    git(
        &pair.b,
        &["commit", "--allow-empty", "-qm", "Move only the commit"],
    );
    pair.different();
}

#[test]
fn script_worktrees_follow_packed_branches_but_recheck_loose_overrides() {
    let pair = Pair::checkouts(CARGO, ROUTED, "", false, true);
    assert_reused(&pair.project.run_in(&pair.b), &[CHECK]);
    git(
        &pair.b,
        &["commit", "--allow-empty", "-qm", "Create a loose ref"],
    );
    pair.different();
}

#[test]
fn script_worktrees_reject_a_changed_common_directory_during_the_proof() {
    let pair = Pair::checkouts(
        CARGO,
        ROUTED,
        r#"
        if branch.ends_with("/two") {
            let link = dir.join("commondir");
            if !link.is_symlink() {
                fs::rename(&link, dir.join("original")).unwrap();
                std::os::unix::fs::symlink("original", link).unwrap();
            }
        }"#,
        false,
        false,
    );
    let mut command = pair.project.sample.kept_command();
    let out = command
        .current_dir(&pair.b)
        .args(["run", "--json", CHECK])
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    let file = fs::read_to_string(pair.b.join(".git")).unwrap();
    let dir = PathBuf::from(file.trim().strip_prefix("gitdir: ").unwrap());
    assert!(dir.join("commondir").is_symlink());
    assert!(
        exit != 0 || own(&report)["cache"]["state"] == "fresh",
        "{report}"
    );
}

#[test]
fn script_worktrees_keep_unrelated_watches_local() {
    let pair = Pair::checkouts(
        CARGO,
        ROUTED,
        r#"
        let other = dir.join("extra");
        watch(&other);"#,
        false,
        false,
    );
    pair.different();
}

#[test]
fn script_worktrees_notice_a_changed_common_directory_even_with_the_same_destination() {
    let pair = Pair::new(
        r#"
        if branch.ends_with("/two") {
            let link = dir.join("commondir");
            let before = fs::read_to_string(&link).unwrap();
            if !before.trim().ends_with("/.") {
                fs::write(link, format!("{}/.\n", before.trim())).unwrap();
            }
        }"#,
    );
    pair.different();
}
