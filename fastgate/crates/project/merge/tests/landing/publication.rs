//! The landing is the receiving branch's one ref transaction, and it stands once made: a checkout
//! whose files cannot follow is named, with the command that finishes the move when the checkout
//! still allows it, and git's lost answer is read from the ref itself.

use crate::fixture::{Fake, Repo, git, refused};
use fastgate_merge::Ended;
use std::path::Path;

/// The stop, as text, so a test can look for its code and its next command.
pub(crate) fn stop(ended: &Ended) -> String {
    format!("{:?}", ended.stop)
}

/// `main` one commit on, so `feature`, one commit on too, needs a merge commit.
pub(crate) fn diverged(repo: &Repo) -> String {
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    repo.commit_in(&repo.main, "main.txt", "main\n", "main moves")
}

/// A `reference-transaction` hook that runs `script` once `refs/heads/main` reaches `phase`.
fn on_main(repo: &Repo, phase: &str, script: &str) {
    on_ref(repo, "main", phase, script);
}

/// A `reference-transaction` hook that runs `script` once `refs/heads/<branch>` reaches `phase`.
pub(crate) fn on_ref(repo: &Repo, branch: &str, phase: &str, script: &str) {
    let hook = repo.hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        format!("#!/bin/sh\n[ \"$1\" = {phase} ] || exit 0\ngrep -q ' refs/heads/{branch}$' || exit 0\n{script}\n"),
    )
    .unwrap();
    executable(&hook);
}

pub(crate) fn executable(path: &Path) {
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

/// The repository's `info/exclude`, shared by every worktree.
fn exclude(repo: &Repo, lines: &str) {
    let common = git(
        &repo.main,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    std::fs::write(Path::new(&common).join("info/exclude"), lines).unwrap();
}

#[test]
fn ignored_files_made_once_the_branch_moved_are_kept_and_no_raw_finish_is_offered() {
    let repo = Repo::new();
    repo.commit_in(&repo.slot, "second.txt", "theirs\n", "a second file");
    diverged(&repo);
    exclude(&repo, "feature.txt\nsecond.txt\n");
    let (first, second) = (repo.main.join("feature.txt"), repo.main.join("second.txt"));
    let script = format!(
        "echo mine > '{}'; echo mine > '{}'",
        first.display(),
        second.display()
    );
    on_main(&repo, "committed", &script);
    let ended = Fake::passing().merge(&repo.request("feature"));
    let landed = ended.report.landed.clone().expect("it landed");
    assert_eq!(repo.tip("main"), landed);
    for local in [&first, &second] {
        assert_eq!(std::fs::read_to_string(local).unwrap(), "mine\n");
    }
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(
        !said.contains("read-tree"),
        "a raw move could overwrite the other file: {said}"
    );
    assert!(
        !said.contains("run the merge again"),
        "it landed already: {said}"
    );
    assert!(said.contains("status"), "{said}");
}

#[test]
fn a_held_index_lock_leaves_the_checkout_at_the_old_commit_with_the_finish_named() {
    let repo = Repo::new();
    let base = diverged(&repo);
    let lock = repo.main.join(".git/index.lock");
    on_main(&repo, "committed", &format!(": > '{}'", lock.display()));
    let ended = Fake::passing().merge(&repo.request("feature"));
    let landed = ended.report.landed.clone().expect("it landed");
    std::fs::remove_file(&lock).unwrap();
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(
        said.contains(&format!("read-tree -m -u {base} {landed}")),
        "{said}"
    );
}

#[test]
fn an_untracked_file_left_during_placement_is_never_committed() {
    let repo = Repo::new();
    let base = diverged(&repo);
    let notes = repo.slot.join("notes.txt");
    let hook = repo.hooks.join("reference-transaction");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q ' refs/heads/feature$' || exit 0\necho private > '{}'\n",
        notes.display()
    );
    std::fs::write(&hook, script).unwrap();
    executable(&hook);
    let mut request = repo.request("feature");
    request.version = ["true"].map(str::to_owned).to_vec();
    let ended = Fake::passing().merge(&request);
    assert!(ended.stop.is_some(), "{:?}", ended.report);
    assert_eq!(repo.tip("main"), base);
    assert!(notes.exists());
    let listed = git(
        &repo.main,
        &["ls-tree", "-r", "--name-only", "refs/heads/feature"],
    );
    assert!(!listed.contains("notes.txt"), "{listed}");
}

/// Kills the git that moves `branch` once it moved, with the repository unreadable until
/// `restore` runs, so no read can say where the branch went.
fn lost_and_unreadable(repo: &Repo, branch: &str) -> impl Fn() {
    let head = repo.main.join(".git/HEAD");
    let aside = repo.main.join(".git/HEAD.aside");
    let script = format!(
        "mv '{}' '{}'; kill -9 $PPID",
        head.display(),
        aside.display()
    );
    on_ref(repo, branch, "committed", &script);
    move || {
        if aside.exists() {
            std::fs::rename(&aside, &head).unwrap();
        }
    }
}

#[test]
fn a_lost_answer_whose_ref_cannot_be_read_back_is_unknown() {
    let repo = Repo::new();
    let base = diverged(&repo);
    let restore = lost_and_unreadable(&repo, "main");
    let ended = Fake::passing().merge(&repo.request("feature"));
    restore();
    let said = stop(&ended);
    assert!(said.contains("FG3030"), "{said}");
    assert_eq!(
        repo.tip("main"),
        repo.tip("feature"),
        "the transaction itself went through"
    );
    let staged = git(&repo.main, &["diff", "--cached", "--name-only", &base]);
    assert_eq!(
        staged, "",
        "the main checkout's index is still the old commit's"
    );
}

#[test]
fn a_lost_answer_while_placing_the_merge_is_unknown_never_a_moved_branch() {
    let repo = Repo::new();
    diverged(&repo);
    let base = repo.tip("main");
    let restore = lost_and_unreadable(&repo, "feature");
    let ended = Fake::passing().merge(&repo.request("feature"));
    restore();
    let said = stop(&ended);
    assert!(said.contains("FG3030"), "{said}");
    assert_eq!(repo.tip("main"), base, "main never moves past an unknown");
}

#[test]
fn a_holder_that_cannot_be_told_after_landing_leaves_the_checkout_pending() {
    let repo = Repo::new();
    diverged(&repo);
    let twin = repo.main.with_file_name("twin");
    let script = format!(
        "git -C '{}' worktree add -q -f '{}' main >/dev/null 2>&1",
        repo.main.display(),
        twin.display()
    );
    on_main(&repo, "committed", &script);
    let mut request = repo.request("feature");
    let out = repo.main.with_file_name("after-ran");
    request.after = ["sh", "-c", &format!(": > '{}'", out.display())]
        .map(str::to_owned)
        .to_vec();
    let ended = Fake::passing().merge(&request);
    let landed = ended.report.landed.clone().expect("it landed");
    assert_eq!(repo.tip("main"), landed);
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(!said.contains("read-tree"), "{said}");
    assert!(!out.exists(), "the after command did not run");
}

#[test]
fn a_checkout_switched_to_another_branch_during_its_file_move_runs_no_after_command() {
    let repo = Repo::new();
    repo.commit_in(&repo.slot, "x.sw", "x\n", "a filtered file");
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let main = repo.main.display().to_string();
    let common = git(
        &repo.main,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    std::fs::write(
        Path::new(&common).join("info/attributes"),
        "*.sw filter=sw\n",
    )
    .unwrap();
    let smudge = format!(
        "sh -c 'unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE; git -C \"{main}\" branch -f other refs/heads/main && git -C \"{main}\" symbolic-ref HEAD refs/heads/other; cat'"
    );
    git(&repo.main, &["config", "filter.sw.smudge", &smudge]);
    let mut request = repo.request("feature");
    let out = repo.main.with_file_name("after-ran");
    request.after = ["sh", "-c", &format!(": > '{}'", out.display())]
        .map(str::to_owned)
        .to_vec();
    let ended = Fake::passing().merge(&request);
    assert!(ended.report.landed.is_some(), "{:?}", ended.report);
    assert_eq!(
        git(&repo.main, &["symbolic-ref", "HEAD"]),
        "refs/heads/other"
    );
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(!out.exists(), "the after command did not run on `other`");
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
#[cfg(target_os = "linux")]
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

/// A successful after command's standard output comes back with the report, so the merge can show
/// a next step it prints; a landing with no after command has none.
#[test]
fn the_after_command_output_comes_back_with_the_report() {
    let repo = Repo::new();
    diverged(&repo);
    let mut request = repo.request("feature");
    request.after = ["sh", "-c", "echo next: open the release PR; echo noise >&2"]
        .map(str::to_owned)
        .to_vec();
    let ended = Fake::passing().merge(&request);
    assert!(ended.stop.is_none(), "{}", stop(&ended));
    assert!(ended.report.after.is_none());
    assert_eq!(
        ended.report.after_output.as_deref(),
        Some("next: open the release PR\n")
    );
    let repo = Repo::new();
    diverged(&repo);
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert!(ended.stop.is_none(), "{}", stop(&ended));
    assert_eq!(ended.report.after_output, None);
}

/// The names of the files this merge changes are longer together than any command line may be.
#[test]
fn a_merge_that_changes_very_many_files_lands() {
    const FILES: usize = 9_000;
    let repo = Repo::new();
    let name = |n: usize| format!("{n:05}-{}", "n".repeat(230));
    let write = |checkout: &Path, text: &str| {
        for n in 0..FILES {
            std::fs::write(checkout.join(name(n)), text).unwrap();
        }
    };
    write(&repo.slot, "one\n");
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "many files");
    let first = Fake::passing().merge(&repo.request("feature"));
    assert!(first.report.landed.is_some(), "{:?}", first.stop);
    write(&repo.slot, "two\n");
    repo.commit_in(&repo.slot, "feature.txt", "newer\n", "change them all");
    let second = Fake::passing().merge(&repo.request("feature"));
    assert!(second.report.landed.is_some(), "{:?}", second.stop);
    assert!(repo.clean(&repo.main));
}
