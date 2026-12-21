//! The one way a test starts git: in a fixture repository, never the repository the tests run
//! from, whoever starts them.
//!
//! A caller such as a git hook, `git bisect run` or `git rebase --exec` exports `GIT_DIR` and the
//! rest of git's local variables for its own repository. A fixture's `git init` under an inherited
//! `GIT_DIR` re-initialises that repository as bare and its commits land on the caller's branch. So
//! git here starts with a cleared environment, no system or global config, a home of its own, and
//! `GIT_CEILING_DIRECTORIES` at the fixture's parent, so it never walks up into a checkout above.

use std::path::Path;
use std::process::Command;

/// git in `dir`, the fixture's own folder, with nothing from the caller but the program search
/// path. A test that needs a variable, such as a hook's `GIT_INDEX_FILE`, sets it on the command.
pub fn command(dir: &Path) -> Command {
    let home = dir.join(".git-fixture-home");
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        // Keep fixture writes synchronous so the next check can inspect a settled checkout.
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "maintenance.auto")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CEILING_DIRECTORIES", dir.parent().unwrap_or(dir))
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
    // Windows starts no process without these.
    for name in ["SYSTEMROOT", "SYSTEMDRIVE", "WINDIR"] {
        if cfg!(windows)
            && let Some(value) = std::env::var_os(name)
        {
            command.env(name, value);
        }
    }
    command
}

/// Runs `git <args>` in `dir` as [`command`] does and returns what it printed. A git that fails
/// fails the test, naming the command and git's own message.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = command(dir)
        .args(args)
        .output()
        .unwrap_or_else(|why| panic!("git {args:?} could not start: {why}"));
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixture made while the caller exports another repository's `GIT_DIR`, as `git bisect run`
    /// does, leaves that repository's config and refs as they were.
    #[test]
    fn a_fixture_never_reaches_the_repository_a_callers_git_dir_names() {
        let caller = tempfile::tempdir().unwrap();
        git(caller.path(), &["init", "-q"]);
        std::fs::write(caller.path().join("a"), "a").unwrap();
        git(caller.path(), &["add", "a"]);
        git(caller.path(), &["commit", "-qm", "caller"]);
        let config = std::fs::read(caller.path().join(".git/config")).unwrap();
        let head = git(caller.path(), &["rev-parse", "HEAD"]);

        let fixture = tempfile::tempdir().unwrap();
        // The child sees the caller's `GIT_DIR`, as it would under `git bisect run`.
        let inherited = caller.path().join(".git");
        let probe = std::env::current_exe().unwrap();
        let out = Command::new(probe)
            .args([
                "test_git::tests::a_fixture_made_under_an_inherited_git_dir",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("GIT_DIR", &inherited)
            .env("GIT_WORK_TREE", fixture.path())
            .env("FG_TEST_GIT_FIXTURE", fixture.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");

        assert_eq!(
            std::fs::read(caller.path().join(".git/config")).unwrap(),
            config,
            "the caller's config changed"
        );
        assert_eq!(git(caller.path(), &["rev-parse", "HEAD"]), head);
        assert!(
            fixture.path().join(".git").is_dir(),
            "the fixture has its own repository"
        );
    }

    /// The child half of the test above: a fixture made, filled and committed under the variables
    /// its caller exports.
    #[test]
    #[ignore = "started by a_fixture_never_reaches_the_repository_a_callers_git_dir_names"]
    fn a_fixture_made_under_an_inherited_git_dir() {
        let Some(dir) = std::env::var_os("FG_TEST_GIT_FIXTURE") else {
            return;
        };
        let dir = Path::new(&dir);
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("b"), "b").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "init"]);
    }
}
