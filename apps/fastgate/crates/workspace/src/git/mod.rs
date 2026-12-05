//! Reads changed paths, merge bases and tracked files from git, relative to the project root.
//!
//! fastgate runs git as a child process, so its answers match what a person gets from the same
//! checkout. Changed paths are the union of three sets, from the merge base of the ref and HEAD: to
//! the index, to the working tree, and the untracked files, with both ends of a rename. A union can
//! only select more, and a staged file whose working copy is gone is still in the commit.
//!
//! It also lists the repository's worktrees and says what a `--git` name means among them, the
//! local branches and the commits: [`Target::resolve`].

mod checkout;
mod diff;
mod inherited;
mod run;
mod shallow;
mod worktree;

use fastgate_diag::codes;
pub use inherited::Inherited;
use run::{fail, git, git_with, line, nul_paths, value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
pub use worktree::{Target, Worktree};

#[cfg(unix)]
fn git_path(bytes: &[u8]) -> Result<PathBuf, std::str::Utf8Error> {
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
fn git_path(bytes: &[u8]) -> Result<PathBuf, std::str::Utf8Error> {
    std::str::from_utf8(bytes).map(PathBuf::from)
}

/// A project root inside a git work tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The work tree's top level.
    pub top: PathBuf,
    /// The project root relative to `top`, with a trailing `/`, or empty when they are one folder.
    pub prefix: String,
    /// The index to read instead of the checkout's own: a calling hook's, when it belongs here.
    pub index: Option<PathBuf>,
    /// The checkout's git directory, which holds its own index; a linked worktree has its own.
    pub git_dir: PathBuf,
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
    /// A changed tracked symlink, relative to the Git top level, when there is one.
    pub tracked_link: Option<String>,
    /// Untracked paths left out because the project ignores them when untracked.
    pub skipped_untracked: usize,
}

/// File names from the same verified index and untracked scan as the changed paths.
pub struct Inventory {
    pub tracked: Vec<String>,
    untracked: Vec<String>,
}

impl Inventory {
    pub fn present(&self, repo: &Repo) -> fastgate_diag::Result<Vec<String>> {
        let mut paths = self.tracked.clone();
        paths.extend(self.untracked.iter().cloned());
        paths.sort();
        paths.dedup();
        repo.on_disk(paths)
    }
}

struct Compared {
    changed: Changed,
    tracked_records: Vec<u8>,
    untracked: Vec<String>,
}

impl Repo {
    /// The git work tree that holds `root`, with this process's inherited git variables checked
    /// against it. A folder outside git, or inside a git directory with no work tree, is FG3001; a
    /// variable that names another checkout is FG3006.
    pub fn open(root: &Path) -> fastgate_diag::Result<Self> {
        Self::open_with(root, &Inherited::from_process())
    }

    /// As [`Repo::open`], with the inherited variables given.
    pub fn open_with(root: &Path, inherited: &Inherited) -> fastgate_diag::Result<Self> {
        let checkout::Paths {
            top,
            prefix,
            git_dir,
        } = checkout::paths(root)?;
        Ok(Self {
            index: inherited.index_for(&top, &git_dir)?,
            git_dir,
            top,
            prefix: value(prefix, "the project's path in the work tree")?,
        })
    }

    /// The commit checked out, or `None` on a branch with no commit yet.
    pub fn head(&self) -> fastgate_diag::Result<Option<String>> {
        let ran = git(
            &self.top,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            &[1],
        )?;
        if ran.code != Some(0) {
            return Ok(None);
        }
        Ok(Some(value(ran.stdout, "HEAD's commit")?))
    }

    /// The checked-out commit's project tree. This says nothing about local file bytes.
    pub fn head_tree(&self) -> fastgate_diag::Result<Option<String>> {
        let expression = self.prefix.strip_suffix('/').map_or_else(
            || "HEAD^{tree}".to_owned(),
            |prefix| format!("HEAD:{prefix}"),
        );
        let ran = self.git(&["rev-parse", "--verify", "--quiet", &expression], &[1])?;
        Ok((ran.code == Some(0)).then(|| line(&ran.stdout)))
    }

    /// The merge base of `reference` and HEAD.
    pub fn merge_base(&self, reference: &str) -> fastgate_diag::Result<String> {
        let commit = self.resolve_commit(reference)?;
        let base = self.git(&["merge-base", &commit, "HEAD"], &[1])?;
        if base.code != Some(0) {
            return Err(self.no_merge_base(reference));
        }
        Ok(line(&base.stdout))
    }

    /// A read-only, zero-context patch against the merge base, including tracked local edits.
    pub fn patch_since(&self, reference: &str) -> fastgate_diag::Result<String> {
        let base = self.merge_base(reference)?;
        let scope = format!(":(literal){}", self.prefix.strip_suffix('/').unwrap_or("."));
        self.git_evidence(&[
            "--no-optional-locks",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &base,
            "--",
            &scope,
        ])
    }

    /// Recent fix and revert commits, with NUL-delimited text line counts.
    pub fn recent_fixes(&self) -> fastgate_diag::Result<String> {
        let scope = format!(":(literal){}", self.prefix.strip_suffix('/').unwrap_or("."));
        self.git_evidence(&[
            "--no-optional-locks",
            "log",
            "--since-as-filter=24 hours ago",
            "--until=now",
            "--full-history",
            "--no-merges",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--regexp-ignore-case",
            "--extended-regexp",
            "--grep=^(fix|revert)([(: ]|$)",
            "--format=%x00%s",
            "--numstat",
            "-z",
            "HEAD",
            "--",
            &scope,
        ])
    }

    fn git_evidence(&self, args: &[&str]) -> fastgate_diag::Result<String> {
        String::from_utf8(self.git(args, &[])?.stdout).map_err(|why| {
            fail(
                &codes::git::GIT_FAILED,
                format!("Git drift evidence is not UTF-8: {why}"),
            )
        })
    }

    fn resolve_commit(&self, reference: &str) -> fastgate_diag::Result<String> {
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
            return Err(self.unknown_ref(reference));
        }
        Ok(line(&resolved.stdout))
    }

    /// Every path changed since the merge base of `reference` and HEAD: in the index, in the working
    /// tree with both ends of a rename, and untracked files that are not ignored. `skip_untracked` gets each
    /// untracked path under the project root, relative to it, and leaves out those it accepts.
    pub fn changed(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<Changed> {
        Ok(self.compare(reference, skip_untracked)?.changed)
    }

    /// The current index, working tree and untracked paths compared with one exact commit.
    pub fn changed_since(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<Changed> {
        Ok(self
            .compare_at(self.resolve_commit(reference)?, skip_untracked)?
            .changed)
    }

    /// Select changes and capture the native checker inventory in the same Git comparison.
    pub fn changed_inventory(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<(Changed, Inventory)> {
        let Compared {
            changed,
            tracked_records,
            untracked,
        } = self.compare(reference, skip_untracked)?;
        let tracked = diff::tracked_paths(&tracked_records)?;
        let relative = |names: Vec<String>| {
            let mut paths: Vec<_> = names
                .into_iter()
                .filter_map(|name| self.relative(&name).map(str::to_owned))
                .collect();
            paths.sort();
            paths.dedup();
            paths
        };
        Ok((
            changed,
            Inventory {
                tracked: relative(tracked),
                untracked: relative(untracked),
            },
        ))
    }

    fn compare(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<Compared> {
        self.compare_at(self.merge_base(reference)?, skip_untracked)
    }

    fn compare_at(
        &self,
        base: String,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<Compared> {
        let (tracked, untracked, tracked_records) = self.changed_paths(&base)?;
        let tracked_link = tracked
            .iter()
            .filter(|change| change.symlink)
            .map(|change| &change.path)
            .min()
            .cloned();
        let mut inside = BTreeSet::new();
        let mut outside = BTreeSet::new();
        let mut skipped_untracked = 0;
        for diff::Change { path, .. } in tracked {
            match self.relative(&path) {
                Some(rel) => inside.insert(rel.to_string()),
                None => outside.insert(path),
            };
        }
        for path in &untracked {
            match self.relative(path) {
                Some(rel) if skip_untracked(rel) => skipped_untracked += 1,
                Some(rel) => {
                    inside.insert(rel.to_string());
                }
                None => {
                    outside.insert(path.clone());
                }
            }
        }
        Ok(Compared {
            changed: Changed {
                base,
                paths: inside.into_iter().collect(),
                outside: outside.into_iter().collect(),
                tracked_link,
                skipped_untracked,
            },
            tracked_records,
            untracked,
        })
    }

    /// The tracked paths that differ from `base` in the index or the working tree, and the
    /// untracked paths, relative to the top level, read from a copy of the index.
    fn changed_paths(
        &self,
        base: &str,
    ) -> fastgate_diag::Result<(Vec<diff::Change>, Vec<String>, Vec<u8>)> {
        let scratch = self.scratch_index()?;
        let index = scratch.path().join("index");
        let read =
            |args: &[&str]| git_with(&self.top, args, &[], Some(&index)).map(|ran| ran.stdout);
        // A sparse checkout can clear the bit when an entry happens to be present on disk.
        // Inspect the copied index with that adjustment disabled, before running either diff.
        let tracked_records = read(&["-c", "core.sparseCheckout=false", "ls-files", "-v", "-z"])?;
        diff::require_complete_index(&tracked_records)?;
        let diff = |cached: &[&str]| {
            // `--ignore-submodules=none`: a moved submodule is a change, whatever the config says.
            // Compare the actual file type, even if Git is configured to stand in for symlinks.
            let mut args = vec![
                "-c",
                "core.symlinks=true",
                "diff",
                "--raw",
                "--no-renames",
                "--no-relative",
            ];
            args.extend(["--no-ext-diff", "--ignore-submodules=none", "-z"]);
            args.extend(cached);
            args.extend([base, "--"]);
            diff::parse(&read(&args)?)
        };
        let mut tracked = diff(&["--cached"])?;
        tracked.extend(diff(&[])?);
        let untracked = nul_paths(&read(&[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
        ])?)?;
        Ok((tracked, untracked, tracked_records))
    }

    /// Every file git tracks under the project root, relative to it, sorted.
    pub fn tracked(&self) -> fastgate_diag::Result<Vec<String>> {
        let all = nul_paths(&self.git(&["ls-files", "-z"], &[])?.stdout)?;
        let mut paths: Vec<String> = all
            .iter()
            .filter_map(|p| self.relative(p).map(String::from))
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// Verifies that the whole checkout still represents this commit. Callers can refuse
    /// paths before Git compares working bytes, including paths tracked only at HEAD.
    pub fn clean_at(
        &self,
        commit: &str,
        allowed: impl Fn(&Path) -> bool,
    ) -> fastgate_diag::Result<bool> {
        if !allowed(&self.top) || self.head()?.as_deref() != Some(commit) {
            return Ok(false);
        }
        let tracked = self.git(&["ls-files", "-v", "-z"], &[])?;
        let committed = self.git(&["ls-tree", "-r", "--name-only", "-z", commit], &[])?;
        if !nul_paths(&tracked.stdout)?.iter().all(|entry| {
            entry
                .strip_prefix("H ")
                .is_some_and(|path| allowed(Path::new(path)))
        }) || !nul_paths(&committed.stdout)?
            .iter()
            .all(|path| allowed(Path::new(path)))
        {
            return Ok(false);
        }
        let changed = self.changed(commit, |_| false)?;
        Ok(changed.base == commit
            && changed.paths.is_empty()
            && changed.outside.is_empty()
            && self.head()?.as_deref() == Some(commit))
    }

    /// The canonical Git directory shared by linked worktrees.
    pub fn common_dir(&self) -> fastgate_diag::Result<PathBuf> {
        let common = self.git(
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            &[],
        )?;
        let path = PathBuf::from(value(common.stdout, "the common git directory's path")?);
        path.canonicalize().map_err(|e| {
            fail(
                &codes::git::GIT_FAILED,
                format!("could not verify the common git directory: {e}"),
            )
        })
    }

    /// Every file under the project root that git tracks or would add, the untracked files its
    /// ignore rules do not exclude, relative to the root and sorted. This is the set a linter
    /// walking the folders finds, because linters skip ignored files too. A tracked file deleted
    /// from disk is left out, because there is nothing to read.
    pub fn files(&self) -> fastgate_diag::Result<Vec<String>> {
        self.on_disk(self.file_candidates()?)
    }

    /// Tracked paths (including missing ones) and unignored untracked paths under the root.
    /// The caller resolves these against the working tree without following unexpected links.
    pub fn file_candidates(&self) -> fastgate_diag::Result<Vec<String>> {
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ];
        let all = nul_paths(&self.git(&args, &[])?.stdout)?;
        let mut paths: Vec<String> = all
            .iter()
            .filter_map(|p| self.relative(p).map(String::from))
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// Ignored untracked entries, with whole ignored directories collapsed to a trailing slash.
    pub fn ignored_candidates(&self) -> fastgate_diag::Result<Vec<String>> {
        let args = [
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ];
        let all = nul_paths(&self.git(&args, &[])?.stdout)?;
        Ok(all
            .iter()
            .filter_map(|path| {
                let relative = self.relative(path).or_else(|| {
                    (path.ends_with('/') && self.prefix.starts_with(path)).then_some("/")
                })?;
                Some(if relative.is_empty() { "/" } else { relative }.into())
            })
            .collect())
    }

    /// Whether Git ignores this literal path under the project root with the current index.
    pub fn ignores(&self, relative: &str) -> fastgate_diag::Result<bool> {
        // The leading ./ keeps a name starting with `:` from becoming pathspec magic.
        let path = format!("./{}{relative}", self.prefix);
        let ran = self.git(&["check-ignore", "-q", "--", &path], &[1])?;
        Ok(ran.code == Some(0))
    }

    /// The effective user ignore file, as selected by Git at the checkout root.
    pub fn excludes_file(&self) -> fastgate_diag::Result<Option<PathBuf>> {
        let config = self.git(
            &["config", "--null", "--path", "--get", "core.excludesFile"],
            &[1],
        )?;
        if config.code == Some(1) {
            let config_home = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
                });
            return Ok(config_home.map(|home| home.join("git/ignore")));
        }
        let path = config
            .stdout
            .strip_suffix(&[0])
            .filter(|value| !value.contains(&0))
            .ok_or_else(|| {
                run::fail(
                    &fastgate_diag::codes::git::GIT_FAILED,
                    "Git did not return one effective excludes file",
                )
            })?;
        if path.is_empty() {
            return Ok(None);
        }
        git_path(path)
            .map(|path| Some(self.top.join(path)))
            .map_err(|why| fail(&codes::git::GIT_FAILED, format!("Git excludes file: {why}")))
    }

    /// `paths`, relative to the project root, without those with nothing on disk. A change can name
    /// a file it deleted: the name is changed, but no content is left to read.
    pub fn on_disk(&self, paths: Vec<String>) -> fastgate_diag::Result<Vec<String>> {
        let root = self.top.join(&self.prefix);
        let mut present = Vec::new();
        for path in paths {
            match std::fs::symlink_metadata(root.join(&path)) {
                Ok(_) => present.push(path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    confirm_missing(&root, &path).map_err(|e| {
                        fail(
                            &codes::git::GIT_FAILED,
                            format!("`{path}` could not be inspected: {e}"),
                        )
                    })?;
                }
                Err(e) => {
                    return Err(fail(
                        &codes::git::GIT_FAILED,
                        format!("`{path}` could not be inspected: {e}"),
                    ));
                }
            }
        }
        Ok(present)
    }

    /// A temporary folder holding a copy of the index in use, as `index`. `git diff` refreshes the
    /// file times in the index it reads and writes it back, even with optional locks off, so the
    /// changes are read from the copy and the checkout's own index is never written or locked. git
    /// replaces an index by renaming a new file over it, so the copy is always a whole index. The
    /// copy keeps the index's modification time, because git compares a file no older than its index
    /// by content: with a newer time, a same-size edit in the second the index was written would
    /// look unchanged. With no index yet the copy is absent, which git reads as an empty index.
    fn scratch_index(&self) -> fastgate_diag::Result<tempfile::TempDir> {
        let failed =
            |what: &str, e: std::io::Error| fail(&codes::git::GIT_FAILED, format!("{what}: {e}"));
        let dir =
            tempfile::tempdir().map_err(|e| failed("no temporary folder for the index", e))?;
        let source = self
            .index
            .clone()
            .unwrap_or_else(|| self.git_dir.join("index"));
        let copy = dir.path().join("index");
        let copied = std::fs::copy(&source, &copy).and_then(|_| {
            let time = std::fs::metadata(&source)?.modified()?;
            std::fs::File::options()
                .write(true)
                .open(&copy)?
                .set_modified(time)
        });
        match copied {
            Ok(()) => Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(dir),
            Err(e) => Err(failed(
                &format!("{} could not be copied", source.display()),
                e,
            )),
        }
    }

    /// git at the top level, reading the index this repo was opened with.
    fn git(&self, args: &[&str], allowed: &[i32]) -> fastgate_diag::Result<run::Ran> {
        git_with(&self.top, args, allowed, self.index.as_deref())
    }

    /// A top-level path relative to the project root, or `None` when it is outside it.
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix(self.prefix.as_str())
    }
}

/// A missing leaf is only a deletion if no ancestor redirected the lookup.
fn confirm_missing(root: &std::path::Path, relative: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let mut path = root.to_path_buf();
    let leaf = std::path::Path::new(relative);
    let mut parts = leaf.components().peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(Error::other("an ancestor is not a plain directory")),
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A `.git` file or folder at `root` or above it, read from the path alone.
fn in_a_checkout(root: &Path) -> bool {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    root.ancestors().any(|d| d.join(".git").exists())
}
