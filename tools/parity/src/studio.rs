//! The Studio checkout the harness reads, through read-only git commands only.

use fastgate_process::process::tree::with_parallel_children;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Studio {
    pub root: PathBuf,
}

impl Studio {
    /// The checkout `FASTGATE_PARITY_STUDIO` names, which `ctl parity` reads from `.env`. A
    /// missing one fails, because a parity check that could not run must never pass, and there is
    /// no default, because a checkout's place is one machine's fact.
    pub fn locate() -> Self {
        let root = std::env::var_os("FASTGATE_PARITY_STUDIO")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .expect(
                "FASTGATE_PARITY_STUDIO names no Studio checkout; ctl parity reads it from .env",
            );
        assert!(
            root.join("scripts/common/targets.sh").is_file()
                && root.join("fastgate.toml").is_file(),
            "FASTGATE_PARITY_STUDIO must name a Studio checkout with a fastgate.toml"
        );
        Self { root }
    }

    /// `git <args>` in the checkout. Every caller passes a read-only command.
    pub fn git(&self, args: &[&str]) -> Vec<u8> {
        read_only_git(&self.root, args)
    }

    /// What the harness compared, for a report: the checkout, its HEAD, and the two files read from
    /// the working tree when they differ from HEAD.
    pub fn described(&self) -> String {
        let head = String::from_utf8_lossy(&self.git(&["rev-parse", "HEAD"]))
            .trim()
            .to_string();
        let files = ["fastgate.toml", "scripts/common/targets.sh"];
        let mut args = vec!["diff", "--name-only", "HEAD", "--"];
        args.extend(files);
        let changed = String::from_utf8_lossy(&self.git(&args))
            .trim()
            .replace('\n', ", ");
        let edits = if changed.is_empty() {
            String::new()
        } else {
            format!(", with uncommitted changes to {changed}")
        };
        format!("{} at {head}{edits}", self.root.display())
    }

    /// Every tracked file.
    pub fn tracked(&self) -> Vec<String> {
        nul_split(&self.git(&["ls-files", "-z"]))
    }

    /// The newest `n` first-parent commits of `branch` that have a parent, each with the paths it
    /// changed against its first parent, renames at both ends.
    pub fn history(&self, branch: &str, n: usize) -> Vec<(String, Vec<String>)> {
        let count = (n + 1).to_string();
        let log = self.git(&[
            "log",
            "--first-parent",
            "--format=%H %P",
            "-n",
            &count,
            branch,
        ]);
        let text = String::from_utf8(log).expect("git log prints ASCII ids");
        text.lines()
            .filter_map(|l| {
                let mut ids = l.split(' ');
                Some((ids.next()?.to_string(), ids.next()?.to_string()))
            })
            .take(n)
            .map(|(commit, parent)| {
                let diff = self.git(&[
                    "diff-tree",
                    "-r",
                    "--no-commit-id",
                    "--name-only",
                    "--no-renames",
                    "-z",
                    &parent,
                    &commit,
                ]);
                (commit, nul_split(&diff))
            })
            .collect()
    }
}

/// A child with a cleared environment: only PATH, a HOME of its own and no user or system git
/// config. Inside a git hook the caller's GIT_DIR, GIT_WORK_TREE and GIT_INDEX_FILE are set, and a
/// child that inherited them would read, or commit into, the caller's repository.
pub fn isolated(program: &str, home: &Path) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    c
}

/// A child that runs fastgate's code: [`isolated`], plus a fixture runtime folder of its own in
/// `home`. A test build of fastgate's crates takes all its scratch from that folder and refuses
/// to start without one, so it never touches the account's scratch; an installed fastgate
/// ignores it.
pub fn isolated_fastgate(program: &str, home: &Path) -> Command {
    let mut c = isolated(program, home);
    c.env("FG_TEST_RUNTIME", home.join("runtime"));
    c
}

/// The test binary itself in a child, as [`isolated_fastgate`] runs it, with the Studio checkout
/// passed on.
pub fn test_binary_child(home: &Path) -> Command {
    let exe = std::env::current_exe().expect("the test binary");
    let mut child = isolated_fastgate(exe.to_str().expect("a UTF-8 test binary path"), home);
    if let Some(value) = std::env::var_os("FASTGATE_PARITY_STUDIO") {
        child.env("FASTGATE_PARITY_STUDIO", value);
    }
    if let Some(slice) = std::env::var_os("FASTGATE_PARITY_CAPTURE_SLICE") {
        child.env("FASTGATE_PARITY_CAPTURE_SLICE", slice);
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            child.env("XDG_RUNTIME_DIR", runtime);
        }
    }
    child
}

/// `git -C <dir> <args>`, isolated, with a HOME of its own that nothing can write into the checkout.
pub fn read_only_git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let home = tempfile::tempdir().expect("a temporary folder");
    let out = with_parallel_children(|| {
        isolated("git", home.path())
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git runs")
    })
    .expect("read-only Git can start");
    let operation = match args.first().copied() {
        Some("rev-parse") => "git rev-parse",
        Some("diff") => "git diff",
        Some("ls-files") => "git ls-files",
        Some("log") => "git log",
        Some("diff-tree") => "git diff-tree",
        _ => "read-only Git command",
    };
    assert!(
        out.status.success(),
        "{operation} exited {:?}",
        out.status.code()
    );
    out.stdout
}

pub fn nul_split(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8(p.to_vec()).expect("Studio's paths are UTF-8"))
        .collect()
}

/// The variable that marks a child of the test binary, so the body runs there instead.
pub const CHILD: &str = "FASTGATE_PARITY_CHILD";

/// Runs `body` in a child of the test binary, as [`test_binary_child`] starts it. fastgate's git crate reads the process's own GIT_DIR, GIT_WORK_TREE and
/// GIT_INDEX_FILE, so only a child keeps a calling hook's repository away from the fastgate side.
pub fn in_child(name: &str, body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let home = tempfile::tempdir().expect("a temporary folder");
    let out = test_binary_child(home.path())
        .env(CHILD, "1")
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .output()
        .expect("the test binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "the parity test child did not pass (exit {:?})",
        out.status.code()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_git_reports_only_the_operation_and_exit() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let failed = std::panic::catch_unwind(|| {
            read_only_git(dir.path(), &["rev-parse", "private-test-token"])
        })
        .expect_err("no Git repository");
        let message = failed.downcast::<String>().expect("failure message");
        assert_eq!(*message, "git rev-parse exited Some(128)");
    }
}
