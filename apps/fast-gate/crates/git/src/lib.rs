//! Reads changed paths, merge bases and tracked files from git, relative to the project root.
//!
//! fast-gate runs git as a child process, so its answers match what a person gets from the same
//! checkout. Changed paths are counted as Studio's `ctl test --changed` counts them: from the merge
//! base of the ref and HEAD, committed, staged, unstaged and untracked, with both ends of a rename.

// A diagnostic is large, and it travels only on the cold path of a failed git call, where its
// size costs nothing that matters.
#![allow(clippy::result_large_err)]

mod run;

use fast_gate_diag::{Diagnostic, codes};
use run::{git, line, nul_paths};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A project root inside a git work tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The work tree's top level.
    pub top: PathBuf,
    /// The project root relative to `top`, with a trailing `/`, or empty when they are one folder.
    pub prefix: String,
}

/// The paths changed since a merge base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    /// The merge base of the ref and HEAD, as a full commit ID.
    pub base: String,
    /// Changed paths under the project root, relative to it, sorted and unique.
    pub paths: Vec<String>,
    /// Changed paths outside the project root, relative to the top level, sorted and unique.
    pub outside: Vec<String>,
    /// Untracked paths left out because the project ignores them when untracked.
    pub skipped_untracked: usize,
}

impl Repo {
    /// The git work tree that holds `root`.
    pub fn open(root: &Path) -> Result<Self, Diagnostic> {
        let out = git(
            root,
            &["rev-parse", "--show-toplevel", "--show-prefix"],
            &[],
        )?;
        let text = String::from_utf8(out.stdout).map_err(|_| {
            Diagnostic::error(
                &codes::git::PATH_NOT_UTF8,
                "the work tree's path is not UTF-8",
            )
        })?;
        let mut lines = text.lines();
        let top = lines.next().filter(|t| !t.is_empty()).ok_or_else(|| {
            Diagnostic::error(
                &codes::git::NOT_A_REPO,
                format!("{} has no work tree", root.display()),
            )
        })?;
        Ok(Self {
            top: PathBuf::from(top),
            prefix: lines.next().unwrap_or_default().to_string(),
        })
    }

    /// The merge base of `reference` and HEAD.
    pub fn merge_base(&self, reference: &str) -> Result<String, Diagnostic> {
        let spec = format!("{reference}^{{commit}}");
        let resolved = git(
            &self.top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &spec,
            ],
            &[1, 128],
        )?;
        if resolved.code != Some(0) {
            return Err(Diagnostic::error(
                &codes::git::UNKNOWN_REF,
                format!("`{reference}` names no commit here"),
            ));
        }
        let commit = line(&resolved.stdout);
        let base = git(&self.top, &["merge-base", &commit, "HEAD"], &[1])?;
        if base.code != Some(0) {
            return Err(Diagnostic::error(
                &codes::git::NO_MERGE_BASE,
                format!("`{reference}` and HEAD share no commit"),
            ));
        }
        Ok(line(&base.stdout))
    }

    /// Every path changed since the merge base of `reference` and HEAD: tracked changes with both
    /// ends of a rename, and untracked files that are not ignored. `skip_untracked` gets each
    /// untracked path under the project root, relative to it, and leaves out those it accepts.
    pub fn changed(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> Result<Changed, Diagnostic> {
        let base = self.merge_base(reference)?;
        let diff = [
            "diff",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "--no-ext-diff",
            "-z",
            &base,
            "--",
        ];
        let tracked = nul_paths(&git(&self.top, &diff, &[])?.stdout)?;
        let others = ["ls-files", "--others", "--exclude-standard", "-z"];
        let untracked = nul_paths(&git(&self.top, &others, &[])?.stdout)?;
        let mut inside = BTreeSet::new();
        let mut outside = BTreeSet::new();
        let mut skipped_untracked = 0;
        for path in tracked {
            match self.relative(&path) {
                Some(rel) => inside.insert(rel.to_string()),
                None => outside.insert(path),
            };
        }
        for path in untracked {
            match self.relative(&path) {
                Some(rel) if skip_untracked(rel) => skipped_untracked += 1,
                Some(rel) => {
                    inside.insert(rel.to_string());
                }
                None => {
                    outside.insert(path);
                }
            }
        }
        Ok(Changed {
            base,
            paths: inside.into_iter().collect(),
            outside: outside.into_iter().collect(),
            skipped_untracked,
        })
    }

    /// Every file git tracks under the project root, relative to it, sorted.
    pub fn tracked(&self) -> Result<Vec<String>, Diagnostic> {
        let all = nul_paths(&git(&self.top, &["ls-files", "-z"], &[])?.stdout)?;
        let mut paths: Vec<String> = all
            .iter()
            .filter_map(|p| self.relative(p).map(String::from))
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// A top-level path relative to the project root, or `None` when it is outside it.
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix(self.prefix.as_str())
    }
}
