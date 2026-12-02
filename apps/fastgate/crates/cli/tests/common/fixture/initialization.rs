use super::{WORKSPACE_OVERRIDE, write};
use crate::common::{LIGHT_JOBS, git, git_command};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

const CASES: &[&str] = &[
    "analysis::evidence::a_filter_that_matches_nothing_is_never_shown_raw",
    "analysis::evidence::a_list_that_fails_is_still_kept_masked",
    "runners::nextest::every_case_keeps_its_own_binary_and_a_second_run_with_priorities_passes",
];

const INIT: &str = "common::fixture::initialization::initializer_process";

#[test]
fn initializer_process() {
    if let Some(root) = std::env::var_os("FG_TEST_FIXTURE_INITIALIZER") {
        write(Path::new(&root));
    }
}

#[test]
fn an_interrupted_fixture_rewrite_cannot_leave_a_ready_marker() {
    let root = tempfile::tempdir().unwrap();
    let fixture = write(root.path());
    fs::write(fixture.join("Cargo.toml"), "# previous fixture version\n").unwrap();
    git(&fixture, &["commit", "-qam", "previous fixture version"]);
    let path = probed_git_path(root.path());
    let stop = root.path().join("fail-status");
    let ready = root.path().join("nextest-fixture.ready");
    fs::write(&stop, b"").unwrap();
    let first = initializer(root.path(), &path).output().unwrap();
    assert!(!first.status.success(), "the rewrite was interrupted");
    let missing = fs::read(&ready).expect_err("the rewrite must revoke readiness");
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    fs::remove_file(stop).unwrap();
    let second = initializer(root.path(), &path).output().unwrap();
    assert!(second.status.success(), "{second:?}");
    let status = git_command(&fixture, &["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(
        status.status.success() && status.stdout.is_empty(),
        "{status:?}"
    );
    assert_eq!(fs::read(ready).unwrap(), b"ready\n");
}

#[test]
fn fixture_initialization_ignores_the_calling_git_hooks_repository() {
    let outer = tempfile::tempdir().unwrap();
    git(outer.path(), &["init", "-q"]);
    git(
        outer.path(),
        &["commit", "-q", "--allow-empty", "-m", "outer"],
    );
    let root = tempfile::tempdir().unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let output = initializer(root.path(), &path)
        .env("GIT_DIR", outer.path().join(".git"))
        .env("GIT_WORK_TREE", outer.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let fixture = root.path().join("nextest-fixture");
    let head = git_command(&fixture, &["rev-parse", "--verify", "HEAD"])
        .output()
        .unwrap();
    assert!(
        head.status.success(),
        "the ready fixture must have a commit: {head:?}"
    );
}

fn initializer(root: &Path, path: &OsStr) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", INIT, "--nocapture"])
        .env("FG_TEST_FIXTURE_INITIALIZER", root)
        .env("PATH", path);
    command
}

#[test]
fn concurrent_cases_initialize_one_cold_nextest_workspace() {
    let root = tempfile::tempdir().expect("private cold fixture root");
    let path = probed_git_path(root.path());
    let mut children: Vec<_> = CASES
        .iter()
        .map(|case| waiting_case(root.path(), &path, case))
        .collect();
    for child in &mut children {
        writeln!(child.stdin.take().unwrap(), "start").expect("release the test case");
    }
    let outputs: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().expect("case finished"))
        .collect();
    let initializations = fs::read_to_string(root.path().join("initializations"))
        .expect("the cold workspace was initialized");
    assert_eq!(initializations, "status\n", "{outputs:#?}");
    for (case, output) in CASES.iter().zip(outputs) {
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{case}: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn waiting_case(root: &Path, path: &OsStr, case: &str) -> Child {
    Command::new("sh")
        .args(["-ec", "read -r start; exec \"$@\"", "cold-fixture"])
        .arg(std::env::current_exe().expect("test binary"))
        .args(["--exact", case, "--nocapture"])
        .env(WORKSPACE_OVERRIDE, root)
        .env("PATH", path)
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn test case")
}

fn probed_git_path(root: &Path) -> OsString {
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        r#"#!/bin/sh
set -eu
if [ "$#" -eq 2 ] && [ "$1" = status ] && [ "$2" = --porcelain ] &&
   [ "${PWD##*/}" = nextest-fixture ]; then
    root=${PWD%/*}
    printf 'status\n' >> "$root/initializations"
    if [ -f "$root/fail-status" ]; then exit 42; fi
fi
exec /usr/bin/git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old))).unwrap()
}
