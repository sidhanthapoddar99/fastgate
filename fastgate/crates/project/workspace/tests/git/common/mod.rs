//! What the git tests share: isolated git children and fixture repos.

#![allow(dead_code)]

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

/// The paths changed since the merge base of `reference` and HEAD, from the comparison a
/// selection runs.
pub(super) fn changes(
    repo: &fastgate_workspace::git::Repo,
    reference: &str,
    skip_untracked: impl Fn(&str) -> bool,
) -> fastgate_diag::Result<fastgate_workspace::git::Changed> {
    repo.changed_tracked(reference, skip_untracked)
        .map(|(changed, _)| changed)
}

/// A child with a cleared environment: only PATH, a HOME of its own and no user or system git
/// config. Inside a git hook the caller's GIT_DIR, GIT_WORK_TREE and GIT_INDEX_FILE are set, and a
/// fixture that inherited them would commit into the caller's repository.
pub(super) fn isolated(program: impl AsRef<OsStr>, home: &Path) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    c
}

/// Set in the child [`in_child`] starts, so the test body runs there and not in the caller.
pub(super) const CHILD: &str = "FG_TEST_CHILD";

/// Runs `body` in a child of this test binary, isolated as a fixture's git is, with `extra`
/// variables added. The library reads the process's own environment and the user's git config, so
/// only a child keeps a global excludes file or a calling hook's GIT_DIR away from it.
pub(super) fn in_child(name: &str, extra: &[(&str, &OsStr)], body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let out = isolated(std::env::current_exe().unwrap(), home.path())
        .env(CHILD, "1")
        .envs(extra.iter().copied())
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .output()
        .expect("the test binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "the child for {name} failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Tests whose body runs in an isolated child.
#[macro_export]
macro_rules! child_tests {
    ($($(#[$attr:meta])* fn $name:ident() $body:block)*) => {
        $(
            $(#[$attr])*
            #[test]
            fn $name() {
                let (_, name) = concat!(module_path!(), "::", stringify!($name))
                    .split_once("::")
                    .expect("integration-test module");
                $crate::git::common::in_child(name, &[], || $body);
            }
        )*
    };
}

/// Runs git in `dir` as an isolated child, and fails the test when git fails.
pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    git_env(dir, args, &[])
}

/// As [`git`], with `env` added, such as a hook's `GIT_INDEX_FILE`.
pub(super) fn git_env(dir: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> String {
    let out = fastgate_base::test_git::command(dir)
        .envs(env.iter().copied())
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub(super) fn write(dir: &Path, path: &str, text: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// A repo with one commit on `main` holding these files, and HEAD on branch `work`.
pub(super) fn repo(files: &[&str]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    for f in files {
        write(dir, f, "one\n");
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "start"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    tmp
}

pub(super) fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "change"]);
}

pub(super) fn none(_: &str) -> bool {
    false
}

/// A repo whose hook index holds a force-added file that the checkout's own index lacks and that
/// is ignored, so neither the working tree diff nor the untracked list can see it.
pub(super) fn hook_index() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = repo(&["README.md"]);
    let dir = tmp.path();
    fs::write(dir.join(".git/info/exclude"), "generated.py\n").unwrap();
    write(dir, "README.md", "two\n");
    write(dir, "api/generated.py", "x\n");
    let index = dir.join(".git/next-index-1.lock");
    fs::copy(dir.join(".git/index"), &index).unwrap();
    git_env(
        dir,
        &["add", "-f", "api/generated.py", "README.md"],
        &[("GIT_INDEX_FILE", index.as_os_str())],
    );
    (tmp, index)
}
