//! The Studio checkout the harness reads, through read-only git commands only.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The testbed: Studio's worktree slot 2 on branch `fast-gate-testbed`, which holds Studio's
/// `fast-gate.toml`. `FASTGATE_PARITY_STUDIO` names another checkout.
pub const TESTBED: &str = "/home/sid/projects/06_04_NeuraSutra/neurasutra-studio/.worktrees/slot-2";

pub struct Studio {
    pub root: PathBuf,
}

impl Studio {
    /// The checkout to compare with. A missing one fails, because a parity check that could not
    /// run must never pass.
    pub fn locate() -> Self {
        let root = std::env::var_os("FASTGATE_PARITY_STUDIO")
            .map_or_else(|| PathBuf::from(TESTBED), PathBuf::from);
        assert!(
            root.join("scripts/common/targets.sh").is_file()
                && root.join("fast-gate.toml").is_file(),
            "{} is no Studio checkout with a fast-gate.toml; set FASTGATE_PARITY_STUDIO",
            root.display()
        );
        Self { root }
    }

    /// `git <args>` in the checkout. Every caller passes a read-only command.
    pub fn git(&self, args: &[&str]) -> Vec<u8> {
        read_only_git(&self.root, args)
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

pub fn read_only_git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let out = isolated("git", dir)
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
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

/// Runs `body` in a child of the test binary, isolated as [`isolated`] is, with the Studio checkout
/// passed on. fast-gate's git crate reads the process's own GIT_DIR, GIT_WORK_TREE and
/// GIT_INDEX_FILE, so only a child keeps a calling hook's repository away from the fast-gate side.
pub fn in_child(name: &str, body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let home = tempfile::tempdir().expect("a temporary folder");
    let exe = std::env::current_exe().expect("the test binary");
    let mut child = isolated(exe.to_str().expect("a UTF-8 test binary path"), home.path());
    if let Some(studio) = std::env::var_os("FASTGATE_PARITY_STUDIO") {
        child.env("FASTGATE_PARITY_STUDIO", studio);
    }
    let out = child
        .env(CHILD, "1")
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .output()
        .expect("the test binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    print!("{stdout}");
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "the child for {name} failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
