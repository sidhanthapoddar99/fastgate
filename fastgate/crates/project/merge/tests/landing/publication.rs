//! The landing is the receiving branch's one ref transaction, and it stands once made: a checkout
//! whose files cannot follow is named, with the command that finishes the move when the checkout
//! still allows it, and git's lost answer is read from the ref itself.

use crate::fixture::{Fake, Repo, git, refused};
use fastgate_merge::Ended;
use std::path::Path;

/// The stop, as text, so a test can look for its code and its next command.
fn stop(ended: &Ended) -> String {
    format!("{:?}", ended.stop)
}

/// `main` one commit on, so `feature`, one commit on too, needs a merge commit.
fn diverged(repo: &Repo) -> String {
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    repo.commit_in(&repo.main, "main.txt", "main\n", "main moves")
}

/// A `reference-transaction` hook that runs `script` once `refs/heads/main` reaches `phase`.
fn on_main(repo: &Repo, phase: &str, script: &str) {
    let hook = repo.hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        format!("#!/bin/sh\n[ \"$1\" = {phase} ] || exit 0\ngrep -q ' refs/heads/main$' || exit 0\n{script}\n"),
    )
    .unwrap();
    executable(&hook);
}

fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_git_writer_killed_after_the_ref_moved_still_lands() {
    let repo = Repo::new();
    let base = diverged(&repo);
    on_main(&repo, "committed", "kill -9 $PPID");
    let ended = Fake::passing().merge(&repo.request("feature"));
    let landed = ended
        .report
        .landed
        .clone()
        .expect("the ref moved, so it landed");
    assert_ne!(landed, base);
    assert_eq!(repo.tip("main"), landed);
    assert!(ended.stop.is_none(), "{}", stop(&ended));
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
}

#[test]
fn an_ignored_file_made_once_the_branch_moved_is_kept_and_the_finish_is_named() {
    let repo = Repo::new();
    let base = diverged(&repo);
    let exclude =
        Path::new(&git(&repo.main, &["rev-parse", "--git-common-dir"])).join("info/exclude");
    let exclude = if exclude.is_absolute() {
        exclude
    } else {
        repo.main.join(exclude)
    };
    std::fs::write(&exclude, "feature.txt\n").unwrap();
    let local = repo.main.join("feature.txt");
    on_main(
        &repo,
        "committed",
        &format!("echo mine > '{}'", local.display()),
    );
    let ended = Fake::passing().merge(&repo.request("feature"));
    let landed = ended.report.landed.clone().expect("it landed");
    assert_eq!(repo.tip("main"), landed);
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "mine\n");
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(
        said.contains(&format!("read-tree -m -u {base} {landed}")),
        "{said}"
    );
}

#[test]
fn a_filter_that_fails_mid_move_is_named_with_no_finish_command() {
    let repo = Repo::new();
    std::fs::write(repo.slot.join("z.boom"), "boom\n").unwrap();
    repo.commit_in(&repo.slot, "shared.txt", "one\ntwo\nfour\n", "a feature");
    repo.commit_in(&repo.main, "main.txt", "main\n", "main moves");
    let main = repo.main.clone();
    let mut driver = Fake::passing();
    driver.on_gate = Some(Box::new(move || {
        let common = git(
            &main,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        std::fs::write(
            Path::new(&common).join("info/attributes"),
            "*.boom filter=boom\n",
        )
        .unwrap();
        git(&main, &["config", "filter.boom.smudge", "false"]);
        git(&main, &["config", "filter.boom.required", "true"]);
    }));
    let ended = driver.merge(&repo.request("feature"));
    let landed = ended.report.landed.clone().expect("the branch moved first");
    assert_eq!(repo.tip("main"), landed);
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(
        !said.contains("read-tree -m -u"),
        "no one command is safe now: {said}"
    );
}

#[test]
fn replaced_history_is_refused_before_anything_moves() {
    let repo = Repo::new();
    let base = diverged(&repo);
    let tip = repo.tip("feature");
    let parent = git(&repo.main, &["rev-parse", &format!("{tip}^")]);
    git(&repo.main, &["replace", "--graft", &tip, &parent, &base]);
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3031");
    assert_eq!(repo.tip("main"), base);
    assert_eq!(repo.tip("feature"), tip);
}

#[test]
fn a_clone_at_a_listed_worktree_path_is_never_written() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.tip("main");
    std::fs::rename(&repo.slot, repo.slot.with_file_name("slot-moved")).unwrap();
    let clone = Repo::clone_at(&repo.main, &repo.slot, "feature");
    let mut request = repo.request("feature");
    request.version = ["sh", "-c", "echo 2 > VERSION"].map(str::to_owned).to_vec();
    let ended = Fake::passing().merge(&request);
    assert!(ended.stop.is_some(), "{:?}", ended.report);
    assert_eq!(repo.tip("main"), base);
    assert_eq!(repo.tip("feature"), tip);
    assert_eq!(
        git(&clone, &["rev-parse", "refs/heads/feature"]),
        tip,
        "the clone is untouched"
    );
}

#[test]
fn a_submodule_checked_out_where_its_commit_changes_is_refused_before_landing() {
    let repo = Repo::new();
    let (before, after) = repo.submodule_at(&repo.main, "sub");
    git(&repo.slot, &["merge", "-q", "--ff-only", "main"]);
    git(
        &repo.slot,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{after},sub"),
        ],
    );
    git(&repo.slot, &["commit", "-q", "-m", "move the submodule"]);
    let base = repo.tip("main");
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    assert_eq!(repo.tip("main"), base);
    assert_eq!(git(&repo.main.join("sub"), &["rev-parse", "HEAD"]), before);
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
}

#[test]
fn an_ignored_link_above_an_added_path_is_never_replaced() {
    let repo = Repo::ignoring("cache\n");
    let private = repo.main.with_file_name("private-cache");
    std::fs::create_dir_all(&private).unwrap();
    std::os::unix::fs::symlink(&private, repo.main.join("cache")).unwrap();
    std::fs::create_dir_all(repo.slot.join("cache")).unwrap();
    std::fs::write(repo.slot.join("cache/new.txt"), "tracked\n").unwrap();
    git(&repo.slot, &["add", "-f", "cache/new.txt"]);
    git(
        &repo.slot,
        &["commit", "-q", "-m", "track a file under cache"],
    );
    let base = repo.tip("main");
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    assert_eq!(repo.tip("main"), base);
    assert!(
        std::fs::symlink_metadata(repo.main.join("cache"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!private.join("new.txt").exists());
}

#[test]
fn an_ignored_file_named_in_bytes_that_are_not_utf8_is_never_overwritten() {
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::ignoring("caf*\n");
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
    std::fs::write(repo.main.join(name), "mine\n").unwrap();
    std::fs::write(repo.slot.join(name), "theirs\n").unwrap();
    git(&repo.slot, &["add", "-f", "--all"]);
    git(&repo.slot, &["commit", "-q", "-m", "track a byte name"]);
    let base = repo.tip("main");
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    assert_eq!(repo.tip("main"), base);
    assert_eq!(
        std::fs::read_to_string(repo.main.join(name)).unwrap(),
        "mine\n"
    );
}

#[test]
fn a_clean_tracked_file_that_becomes_a_link_or_a_folder_a_file_lands() {
    let repo = Repo::new();
    std::fs::create_dir_all(repo.main.join("dir")).unwrap();
    std::fs::write(repo.main.join("dir/a.txt"), "a\n").unwrap();
    repo.commit_in(&repo.main, "link.txt", "a file\n", "a file and a folder");
    git(&repo.slot, &["merge", "-q", "--ff-only", "main"]);
    std::fs::remove_file(repo.slot.join("link.txt")).unwrap();
    std::os::unix::fs::symlink("shared.txt", repo.slot.join("link.txt")).unwrap();
    std::fs::remove_dir_all(repo.slot.join("dir")).unwrap();
    let tip = repo.commit_in(&repo.slot, "dir", "a file now\n", "types change");
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert!(ended.stop.is_none(), "{}", stop(&ended));
    assert_eq!(repo.tip("main"), tip);
    assert!(
        std::fs::symlink_metadata(repo.main.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
}

#[test]
fn an_ignored_file_inside_a_folder_that_becomes_a_file_is_kept() {
    let repo = Repo::ignoring("*.tmp\n");
    std::fs::create_dir_all(repo.main.join("dir")).unwrap();
    std::fs::write(repo.main.join("dir/a.txt"), "a\n").unwrap();
    repo.commit_in(&repo.main, "dir/a.txt", "a\n", "a folder");
    git(&repo.slot, &["merge", "-q", "--ff-only", "main"]);
    std::fs::write(repo.main.join("dir/cache.tmp"), "mine\n").unwrap();
    std::fs::remove_dir_all(repo.slot.join("dir")).unwrap();
    repo.commit_in(
        &repo.slot,
        "dir",
        "a file now\n",
        "the folder becomes a file",
    );
    let base = repo.tip("main");
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    assert_eq!(repo.tip("main"), base);
    assert_eq!(
        std::fs::read_to_string(repo.main.join("dir/cache.tmp")).unwrap(),
        "mine\n"
    );
}

#[test]
fn the_version_command_holds_the_merge_lease_and_the_checkout_lock() {
    let repo = Repo::new();
    diverged(&repo);
    let mut request = repo.request("feature");
    let script = "for lock in fastgate-merge.lock fastgate-checkout.lock; do ls -l /proc/$$/fd | grep -q \"$lock\" || { echo \"no $lock\" >&2; exit 1; }; done";
    request.version = ["sh", "-c", script].map(str::to_owned).to_vec();
    let ended = Fake::passing().merge(&request);
    assert!(ended.stop.is_none(), "{}", stop(&ended));
}

#[test]
fn the_after_command_runs_where_the_landed_commit_is_checked_out() {
    let repo = Repo::new();
    diverged(&repo);
    let moved_to = repo.main.with_file_name("w2");
    let (main, w2) = (repo.main.clone(), moved_to.clone());
    let mut driver = Fake::passing();
    driver.on_gate = Some(Box::new(move || {
        git(&main, &["switch", "-q", "-c", "other"]);
        git(
            &main,
            &["worktree", "add", "-q", w2.to_str().unwrap(), "main"],
        );
    }));
    let mut request = repo.request("feature");
    let out = repo.main.with_file_name("after-ran-in");
    request.after = ["sh", "-c", &format!("pwd -P > '{}'", out.display())]
        .map(str::to_owned)
        .to_vec();
    let ended = driver.merge(&request);
    assert!(ended.stop.is_none(), "{}", stop(&ended));
    let ran_in = std::fs::read_to_string(&out).unwrap();
    assert_eq!(
        Path::new(ran_in.trim()),
        std::fs::canonicalize(&moved_to).unwrap()
    );
    assert_eq!(
        ended.report.into_checkout.as_deref(),
        Some(moved_to.as_path())
    );
}
