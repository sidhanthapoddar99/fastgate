use super::WORKSPACE_OVERRIDE;
use crate::common::LIGHT_JOBS;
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
   [ "$PWD" = "${FG_TEST_NEXTEST_FIXTURE_ROOT-}/nextest-fixture" ]; then
    printf 'status\n' >> "$FG_TEST_NEXTEST_FIXTURE_ROOT/initializations"
fi
exec /usr/bin/git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old))).unwrap()
}
