//! The test fixtures never touch the repository the tests run from, even when the caller's
//! environment points git at it, as a git hook's does.

use crate::common;
use std::path::Path;
use std::process::Command;

const CHILD: &str = "FG_TEST_FIXTURE_CHILD";

/// HEAD, the index and the file list of the repository at `dir`.
fn snapshot(dir: &Path) -> (String, Vec<u8>, Vec<String>) {
    let head = std::fs::read_to_string(dir.join(".git/HEAD")).expect("HEAD");
    let refs = std::fs::read_to_string(dir.join(".git/refs/heads/main")).unwrap_or_default();
    let index = std::fs::read(dir.join(".git/index")).expect("index");
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    (head + &refs, index, files)
}

#[test]
#[ignore = "run only as a child of a_sample_never_writes_to_the_callers_repository"]
fn sample_child() {
    let witness = std::env::var_os(CHILD).expect("run only as a child");
    let base = tempfile::tempdir().expect("an empty template directory");
    let copy = tempfile::tempdir().expect("a private fixture repository");
    common::sample_repo::populate_with_fresh_template(copy.path(), base.path());
    let _sample = common::Sample::new();
    std::fs::write(witness, "ran").expect("report the child fixture ran");
}

#[test]
fn a_sample_never_writes_to_the_callers_repository() {
    let caller = tempfile::tempdir().expect("temp");
    std::fs::write(caller.path().join("keep.txt"), "keep\n").expect("write");
    common::git(caller.path(), &["init", "-q", "-b", "main"]);
    common::git(caller.path(), &["add", "-A"]);
    common::git(caller.path(), &["commit", "-q", "-m", "caller"]);
    let before = snapshot(caller.path());

    let witness = tempfile::NamedTempFile::new().expect("child witness");
    let git_dir = caller.path().join(".git");
    let ok = Command::new(std::env::current_exe().expect("this test binary"))
        .args([
            "--exact",
            "runners::fixtures::sample_child",
            "--ignored",
            "--test-threads=1",
        ])
        .env(CHILD, witness.path())
        .env("GIT_DIR", &git_dir)
        .env("GIT_WORK_TREE", caller.path())
        .env("GIT_INDEX_FILE", git_dir.join("index"))
        .status()
        .expect("spawn")
        .success();
    assert!(ok, "the child failed to build a sample");
    assert_eq!(
        std::fs::read_to_string(witness.path()).expect("child witness"),
        "ran"
    );
    assert_eq!(
        snapshot(caller.path()),
        before,
        "the caller's repository changed"
    );
}

#[test]
fn samples_keep_their_own_git_state_after_copying_the_template() {
    let modified = common::Sample::new();
    let peer = common::Sample::new();
    let before = snapshot(peer.dir.path());
    assert_ne!(modified.home.path(), peer.home.path());

    let dir = modified.dir.path();
    crate::common::write_test_project(dir.join("fastgate.toml"), "# private change\n")
        .expect("edit the config");
    common::git(dir, &["commit", "-qam", "change only this sample"]);
    common::git(dir, &["config", "fixture.local", "modified"]);

    let fresh = common::Sample::new();
    assert_eq!(snapshot(peer.dir.path()), before);
    assert_eq!(snapshot(fresh.dir.path()), before);
    assert_eq!(
        std::fs::read(peer.dir.path().join(".git/config")).expect("peer config"),
        std::fs::read(fresh.dir.path().join(".git/config")).expect("fresh config"),
    );
    let status = common::git_command(fresh.dir.path(), &["status", "--porcelain"])
        .output()
        .expect("git status runs");
    assert!(
        status.status.success() && status.stdout.is_empty(),
        "{status:?}"
    );
    let history = common::git_command(fresh.dir.path(), &["log", "--format=%s", "main"])
        .output()
        .expect("git log runs");
    assert!(history.status.success(), "{history:?}");
    assert_eq!(history.stdout, b"edit .gitignore\nsample\n");
}
