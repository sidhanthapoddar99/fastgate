//! A repository with `main` in its main checkout and a branch in a linked worktree, and a driver
//! whose gate answers as a test says.

use fastgate_merge::{Driver, Ended, GateVerdict, Request, merge};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) struct Repo {
    _dir: tempfile::TempDir,
    pub(crate) main: PathBuf,
    pub(crate) slot: PathBuf,
    pub(crate) lease: PathBuf,
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

impl Repo {
    /// `main` with `shared.txt`, and `feature` checked out in a linked worktree.
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let hooks = dir.path().join("no-hooks");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Fixture"),
            ("user.email", "fixture@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", hooks.to_str().unwrap()),
        ] {
            git(&main, &["config", key, value]);
        }
        let repo = Self {
            slot: dir.path().join("slot"),
            lease: dir.path().join("home/merge/project.lock"),
            main,
            _dir: dir,
        };
        repo.commit_in(&repo.main, "shared.txt", "one\ntwo\nthree\n", "start");
        git(
            &repo.main,
            &["worktree", "add", "-q", "-b", "feature", "../slot"],
        );
        repo
    }

    pub(crate) fn commit_in(
        &self,
        checkout: &Path,
        file: &str,
        text: &str,
        message: &str,
    ) -> String {
        std::fs::write(checkout.join(file), text).unwrap();
        git(checkout, &["add", "--all"]);
        git(checkout, &["commit", "-q", "-m", message]);
        self.tip_in(checkout)
    }

    pub(crate) fn tip_in(&self, checkout: &Path) -> String {
        git(checkout, &["rev-parse", "HEAD"])
    }

    pub(crate) fn tip(&self, branch: &str) -> String {
        git(&self.main, &["rev-parse", &format!("refs/heads/{branch}")])
    }

    pub(crate) fn request(&self, branch: &str) -> Request {
        Request {
            from: self.main.clone(),
            branch: branch.to_owned(),
            into: Some("main".to_owned()),
            version: Vec::new(),
            version_args: Vec::new(),
            after: Vec::new(),
            lease: self.lease.clone(),
            dry_run: false,
        }
    }
}

/// A driver whose gate gives `verdict` and records what it was asked to gate.
pub(crate) struct Fake {
    pub(crate) verdict: GateVerdict,
    pub(crate) gated: Vec<(PathBuf, String)>,
    pub(crate) said: Vec<String>,
    pub(crate) stop: bool,
}

impl Fake {
    pub(crate) fn passing() -> Self {
        Self::giving(GateVerdict::Passed)
    }

    pub(crate) fn giving(verdict: GateVerdict) -> Self {
        Self {
            verdict,
            gated: Vec::new(),
            said: Vec::new(),
            stop: false,
        }
    }

    pub(crate) fn merge(&mut self, request: &Request) -> Ended {
        merge(request, self)
    }
}

impl Driver for Fake {
    fn say(&mut self, line: &str) {
        self.said.push(line.to_owned());
    }

    fn gate(&mut self, checkout: &Path, commit: &str) -> GateVerdict {
        assert_eq!(
            git(checkout, &["rev-parse", "HEAD"]),
            commit,
            "the gate sees the commit"
        );
        assert_eq!(
            git(checkout, &["status", "--porcelain"]),
            "",
            "and nothing else"
        );
        self.gated.push((checkout.to_owned(), commit.to_owned()));
        self.verdict
    }

    fn interrupted(&self) -> bool {
        self.stop
    }
}

/// The code of the diagnostic a stopped landing gives.
pub(crate) fn refused(ended: &Ended) -> &'static str {
    match &ended.stop {
        Some(fastgate_merge::Stop::Refused { why, .. }) => why.code.id,
        other => panic!("not refused: {other:?}"),
    }
}
