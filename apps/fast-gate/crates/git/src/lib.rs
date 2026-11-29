//! Reads changed paths, merge bases and tracked files from git, relative to the project root.
//!
//! fast-gate runs git as a child process, so its answers match what a person gets from the same
//! checkout. Changed paths are the union of three sets, from the merge base of the ref and HEAD: to
//! the index, to the working tree, and the untracked files, with both ends of a rename. A union can
//! only select more, and a staged file whose working copy is gone is still in the commit.

mod inherited;
mod run;

use fast_gate_diag::codes;
pub use inherited::Inherited;
use run::{fail, git, git_with, line, nul_paths, value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A project root inside a git work tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The work tree's top level.
    pub top: PathBuf,
    /// The project root relative to `top`, with a trailing `/`, or empty when they are one folder.
    pub prefix: String,
    /// The index to read instead of the checkout's own: a calling hook's, when it belongs here.
    pub index: Option<PathBuf>,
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
    /// The git work tree that holds `root`, with this process's inherited git variables checked
    /// against it. A folder outside git, or inside a git directory with no work tree, is FG3001; a
    /// variable that names another checkout is FG3006.
    pub fn open(root: &Path) -> fast_gate_diag::Result<Self> {
        Self::open_with(root, &Inherited::from_process())
    }

    /// As [`Repo::open`], with the inherited variables given.
    pub fn open_with(root: &Path, inherited: &Inherited) -> fast_gate_diag::Result<Self> {
        let inside = git(root, &["rev-parse", "--is-inside-work-tree"], &[128])?;
        if inside.code != Some(0) {
            return Err(fail(
                &codes::git::NOT_A_REPO,
                format!(
                    "{} is not in a git work tree: {}",
                    root.display(),
                    inside.stderr
                ),
            ));
        }
        if line(&inside.stdout) != "true" {
            return Err(fail(
                &codes::git::NOT_A_REPO,
                format!(
                    "{} is inside a git directory, not a work tree",
                    root.display()
                ),
            ));
        }
        // One value per call: a path may hold a newline, so two values on two lines cannot be
        // told apart.
        let top = git(root, &["rev-parse", "--show-toplevel"], &[])?;
        let prefix = git(root, &["rev-parse", "--show-prefix"], &[])?;
        let git_dir = git(root, &["rev-parse", "--absolute-git-dir"], &[])?;
        let top = PathBuf::from(value(top.stdout, "the work tree's path")?);
        let git_dir = PathBuf::from(value(git_dir.stdout, "the git directory's path")?);
        Ok(Self {
            index: inherited.index_for(&top, &git_dir)?,
            top,
            prefix: value(prefix.stdout, "the project's path in the work tree")?,
        })
    }

    /// The merge base of `reference` and HEAD.
    pub fn merge_base(&self, reference: &str) -> fast_gate_diag::Result<String> {
        let spec = format!("{reference}^{{commit}}");
        let args = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ];
        // With `--quiet`, a name that resolves to no commit exits 1; any other failure is git's.
        let resolved = self.git(&args, &[1])?;
        if resolved.code != Some(0) {
            return Err(fail(
                &codes::git::UNKNOWN_REF,
                format!("`{reference}` names no commit here"),
            ));
        }
        let commit = line(&resolved.stdout);
        let base = self.git(&["merge-base", &commit, "HEAD"], &[1])?;
        if base.code != Some(0) {
            return Err(fail(
                &codes::git::NO_MERGE_BASE,
                format!("`{reference}` and HEAD share no commit"),
            ));
        }
        Ok(line(&base.stdout))
    }

    /// Every path changed since the merge base of `reference` and HEAD: in the index, in the working
    /// tree with both ends of a rename, and untracked files that are not ignored. `skip_untracked` gets each
    /// untracked path under the project root, relative to it, and leaves out those it accepts.
    pub fn changed(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fast_gate_diag::Result<Changed> {
        let base = self.merge_base(reference)?;
        let diff = |cached: &[&str]| -> fast_gate_diag::Result<Vec<String>> {
            let mut args = vec!["diff", "--name-only", "--no-renames", "--no-relative"];
            args.extend(["--no-ext-diff", "-z"]);
            args.extend(cached);
            args.extend([base.as_str(), "--"]);
            nul_paths(&self.git(&args, &[])?.stdout)
        };
        let mut tracked = diff(&["--cached"])?;
        tracked.extend(diff(&[])?);
        let others = ["ls-files", "--others", "--exclude-standard", "-z"];
        let untracked = nul_paths(&self.git(&others, &[])?.stdout)?;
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
    pub fn tracked(&self) -> fast_gate_diag::Result<Vec<String>> {
        let all = nul_paths(&self.git(&["ls-files", "-z"], &[])?.stdout)?;
        let mut paths: Vec<String> = all
            .iter()
            .filter_map(|p| self.relative(p).map(String::from))
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// git at the top level, reading the index this repo was opened with.
    fn git(&self, args: &[&str], allowed: &[i32]) -> fast_gate_diag::Result<run::Ran> {
        git_with(&self.top, args, allowed, self.index.as_deref())
    }

    /// A top-level path relative to the project root, or `None` when it is outside it.
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix(self.prefix.as_str())
    }
}
