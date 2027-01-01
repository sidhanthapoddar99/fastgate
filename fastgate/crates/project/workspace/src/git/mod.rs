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
pub mod ignore;
mod inherited;
mod listing;
mod place;
mod refreshed;
pub mod routing;
mod run;
mod shallow;
mod uncommitted;
mod worktree;

use crate::config::IGNORED;
use crate::select::{Reason, Why};
pub use diff::Hidden;
use fastgate_base::{fs::own_output, started::Mark};
use fastgate_diag::codes;
pub use inherited::Inherited;
pub use listing::{ForLook, LsFiles, Reading, Turn};
pub use place::{Place, checkout_top, git_folders, left_behind, top as checkout_root};
pub use refreshed::keep_indexes_in;
pub use run::{Ran, command, git as run_git, ignored_whole, workload_vars, would_ignore};
use run::{fail, git, git_with, line, nul_paths, value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
pub use uncommitted::{Differs, Uncommitted};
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
    /// The common git directory as the opening call printed it, not yet verified. `None` makes
    /// [`Repo::common_dir`] ask git.
    pub common: Option<PathBuf>,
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
    /// The links that Git tracks, and the untracked ones left out as [`Self::skipped_untracked`],
    /// relative to the Git top level. What such a link leads to can change all the same.
    pub links: Vec<String>,
    /// An index entry whose flag can hide an edit from this list, when there is one.
    pub hidden: Option<Hidden>,
    /// Untracked paths left out because the project ignores them when untracked.
    pub skipped_untracked: usize,
    /// Those of `paths` that Git does not track.
    pub untracked: BTreeSet<String>,
    /// Those of `paths` whose every diff record was a regular content edit with the same path and
    /// file mode (not added, removed, renamed, type-changed, mode-changed or untracked).
    pub content_only: BTreeSet<String>,
    /// Files, relative to the top level, left out because they are no change of the project: the
    /// untracked ones that this process's own output leads to, such as a run's report, and the
    /// list of ignored warnings. A caller that commits what it finds must count them.
    pub own_output: Vec<String>,
}

impl Changed {
    /// Why this list cannot narrow a changed-only run, so it selects every automatic target: a
    /// changed tracked symlink can redirect any input, and an index flag can hide an edit.
    pub fn unsure(&self) -> Option<Reason> {
        let link = (self.tracked_link.as_ref()).map(|path| (path, Why::TrackedLinkChanged));
        let hidden = (self.hidden.as_ref()).map(|hidden| (&hidden.path, Why::HiddenIndexEntry));
        link.or(hidden).map(|(path, why)| Reason {
            path: Some(path.clone()),
            why,
        })
    }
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

/// What one look at a copy of the index lists, relative to the top level.
struct Listed {
    tracked: Vec<diff::Change>,
    untracked: Vec<String>,
    own_output: Vec<String>,
    tracked_records: Vec<u8>,
    hidden: Option<Hidden>,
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
            common,
        } = checkout::paths(root)?;
        Ok(Self {
            index: inherited.index_for(&top, &git_dir)?,
            git_dir,
            common,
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

    /// The name that Git has for the person who works here. `None` without one, and for one that
    /// holds an email address.
    pub fn user_name(&self) -> Option<String> {
        let ran = self.git(&["config", "--get", "user.name"], &[1]).ok()?;
        let name = line(&ran.stdout);
        (!name.is_empty() && !name.contains('@')).then_some(name)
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

    /// The standard output of a read-only git command at the top level, reading the index this
    /// repo was opened with. Any exit code but 0 is an error naming the command and git's message.
    pub fn read(&self, args: &[&str]) -> fastgate_diag::Result<Vec<u8>> {
        Ok(self.git(args, &[])?.stdout)
    }

    /// Read Git objects in a batch at the top level. The command takes its
    /// object names on standard input and must not depend on the index.
    pub fn read_input(&self, args: &[&str], input: &[u8]) -> fastgate_diag::Result<Vec<u8>> {
        Ok(run::git_input(&self.top, args, &[], input)?.stdout)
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

    /// Every path changed since the merge base of `reference` and HEAD: in the index, in the
    /// working tree with both ends of a rename, and untracked files that are not ignored.
    /// `skip_untracked` gets each untracked path under the project root, relative to it, and leaves
    /// out those it accepts. With it come the tracked names under the project root, read from the
    /// same copy of the index, or `None` when a name is not UTF-8, so a caller that only narrows
    /// its work with them goes on without them.
    pub fn changed_tracked(
        &self,
        reference: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<(Changed, Option<Vec<String>>)> {
        let Compared {
            changed,
            tracked_records,
            ..
        } = self.compare(reference, skip_untracked)?;
        let tracked = diff::tracked_paths(&tracked_records).ok();
        Ok((changed, tracked.map(|names| self.below_root(names))))
    }

    /// As [`Repo::changed_tracked`], with the untracked names too. Every name must be read, so
    /// one that is not UTF-8 is an error.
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
        Ok((
            changed,
            Inventory {
                tracked: self.below_root(tracked),
                untracked: self.below_root(untracked),
            },
        ))
    }

    /// The names under the project root, relative to it, sorted and each once.
    fn below_root(&self, names: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
        let mut paths: Vec<String> = names
            .into_iter()
            .filter_map(|name| self.read_by_checks(name.as_ref()).map(str::to_owned))
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// As [`Repo::changed_since`] the commit `head`, which [`Repo::head`] gave, with the files that
    /// [`Repo::list_now`] listed a moment ago. Git compares the tracked files again.
    pub fn changed_since_listed(
        &self,
        head: &str,
        skip_untracked: impl Fn(&str) -> bool,
    ) -> fastgate_diag::Result<Changed> {
        Ok(self
            .compare_with(head.to_owned(), skip_untracked, true)?
            .changed)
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
        self.compare_with(base, skip_untracked, false)
    }

    fn compare_with(
        &self,
        base: String,
        skip_untracked: impl Fn(&str) -> bool,
        listed: bool,
    ) -> fastgate_diag::Result<Compared> {
        let Listed {
            mut tracked,
            mut untracked,
            mut own_output,
            tracked_records,
            hidden,
        } = self.changed_paths(&base, listed)?;
        let ignored = self.prefix.clone() + IGNORED;
        let all = tracked.len() + untracked.len();
        tracked.retain(|change| change.path != ignored);
        untracked.retain(|path| *path != ignored);
        if tracked.len() + untracked.len() < all {
            own_output.push(ignored);
        }
        let tracked_link = tracked
            .iter()
            .filter(|change| change.symlink)
            .map(|change| &change.path)
            .min()
            .cloned();
        let mut inside = BTreeSet::new();
        let mut outside = BTreeSet::new();
        let mut loose = BTreeSet::new();
        let mut content_only = BTreeSet::new();
        let mut structural = BTreeSet::new();
        let mut skipped_untracked = 0;
        let mut links = diff::tracked_links(&tracked_records)?;
        for diff::Change {
            path,
            content_only: bytes_only,
            ..
        } in tracked
        {
            match self.relative(&path) {
                Some(rel) => {
                    let rel = rel.to_string();
                    if bytes_only {
                        content_only.insert(rel.clone());
                    } else {
                        structural.insert(rel.clone());
                    }
                    inside.insert(rel);
                }
                None => {
                    outside.insert(path);
                }
            };
        }
        for path in &untracked {
            match self.relative(path) {
                Some(rel) if skip_untracked(rel) => {
                    skipped_untracked += 1;
                    links.extend(self.top.join(path).is_symlink().then(|| path.clone()));
                }
                // A path that is also a tracked change, such as one just taken out of the index,
                // counts as tracked.
                Some(rel) => {
                    let rel = rel.to_string();
                    structural.insert(rel.clone());
                    if inside.insert(rel.clone()) {
                        loose.insert(rel);
                    }
                }
                None => {
                    outside.insert(path.clone());
                }
            }
        }
        content_only.retain(|path| !structural.contains(path));
        Ok(Compared {
            changed: Changed {
                base,
                paths: inside.into_iter().collect(),
                outside: outside.into_iter().collect(),
                tracked_link,
                links,
                hidden,
                skipped_untracked,
                untracked: loose,
                content_only,
                own_output,
            },
            tracked_records,
            untracked,
        })
    }

    /// The tracked paths that differ from `base` in the index or the working tree, and the
    /// untracked paths, relative to the top level, read from a copy of the index, with the first
    /// entry whose flag can hide an edit from them. The file that this command writes its own
    /// output to is no change of the project. `listed` takes the entries and the untracked paths
    /// from the listing this process kept, when it was read from the index that was copied.
    fn changed_paths(&self, base: &str, listed: bool) -> fastgate_diag::Result<Listed> {
        let (mark, began) = (Mark::now(), Some(std::time::Instant::now()));
        let (scratch, read_from) = self.scratch_index()?;
        let index = scratch.path().join("index");
        let read =
            |args: &[&str]| git_with(&self.top, args, &[], Some(&index)).map(|ran| ran.stdout);
        // The entries come before either diff, as the first look of the run takes them.
        let kept = (listed && read_from.is_some() && read_from == self.index_identity())
            .then(|| self.kept_listing())
            .flatten();
        let listed = match &kept {
            Some(kept) => Arc::clone(kept),
            None => Arc::new(LsFiles::read(read)?),
        };
        let hidden = diff::require_complete_index(&listed.tracked)?;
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
        let (own_output, untracked): (Vec<_>, Vec<_>) = nul_paths(&listed.untracked)?
            .into_iter()
            .partition(|path| own_output::is_at(&self.top, path));
        // With no entry flagged, the adjustment above changes nothing, so the look lists the same.
        let tracked_records = listed.tracked.clone();
        if kept.is_none() {
            let reading = listing::Reading {
                identity: read_from,
                began,
                mark,
            };
            self.keep_read(reading, Arc::unwrap_or_clone(listed));
        }
        Ok(Listed {
            tracked,
            untracked,
            own_output,
            tracked_records,
            hidden,
        })
    }

    /// Every file git tracks under the project root, relative to it, sorted. A listing this process
    /// kept answers while the index is the file it was read from, because the index alone says
    /// what Git tracks.
    pub fn tracked(&self) -> fastgate_diag::Result<Vec<String>> {
        if let Some(kept) = self.kept_tracked() {
            return Ok(kept);
        }
        let all = nul_paths(&self.git(&["ls-files", "-z"], &[])?.stdout)?;
        Ok(self.below_root(all))
    }

    /// [`Repo::tracked`] without the files deleted from disk. A check of the config against the
    /// project's files reads this, because the working tree is the truth: a tracked file whose
    /// deletion is not yet staged is gone. Each name costs one `lstat`.
    pub fn tracked_on_disk(&self) -> fastgate_diag::Result<Vec<String>> {
        self.on_disk(self.tracked()?)
    }

    /// The canonical Git directory shared by linked worktrees. The path the opening call printed
    /// is resolved again here, so no second git call is needed.
    pub fn common_dir(&self) -> fastgate_diag::Result<PathBuf> {
        let path = match &self.common {
            Some(path) => path.clone(),
            None => {
                let common = self.git(
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                    &[],
                )?;
                PathBuf::from(value(common.stdout, "the common git directory's path")?)
            }
        };
        fastgate_base::path::canonical(&path).map_err(|e| {
            fail(
                &codes::git::GIT_FAILED,
                format!("could not verify the common git directory: {e}"),
            )
        })
    }

    /// Whether this is a linked worktree: Git gives it a directory of its own beside the one that
    /// all worktrees share. A main checkout, a clone and a submodule have one directory for both.
    pub fn linked(&self) -> fastgate_diag::Result<bool> {
        let common = self.common_dir()?;
        let own = fastgate_base::path::canonical(&self.git_dir).map_err(|e| {
            fail(
                &codes::git::GIT_FAILED,
                format!("could not verify the git directory: {e}"),
            )
        })?;
        Ok(own != common)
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
            "-t",
            "--cached",
            "--others",
            "--exclude-standard",
        ];
        let all = nul_paths(&self.git(&args, &[])?.stdout)?;
        let mut paths: Vec<String> = all
            .iter()
            .filter_map(|entry| {
                let (tag, path) = entry.split_once(' ')?;
                let untracked = tag == "?";
                (!untracked || !own_output::is_at(&self.top, path))
                    .then(|| self.read_by_checks(path).map(String::from))
                    .flatten()
            })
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

    /// `paths`, relative to the project root, without those with nothing on disk. A change can name
    /// a file it deleted: the name is changed, but no content is left to read.
    pub fn on_disk(&self, paths: Vec<String>) -> fastgate_diag::Result<Vec<String>> {
        let root = self.top.join(&self.prefix);
        if paths.len() < 256 {
            return check_on_disk(&root, paths);
        }
        let threads = fastgate_base::threads::own_or_one().min(8);
        let chunks: Vec<&[String]> = paths.chunks(paths.len().div_ceil(threads).max(1)).collect();
        let kept = fastgate_base::parallel::ordered(&chunks, threads, |chunk| {
            let mut flags = Vec::with_capacity(chunk.len());
            for path in *chunk {
                flags.push(inspect_on_disk(&root, path)?);
            }
            Ok::<_, Box<fastgate_diag::Diagnostic>>(flags)
        });
        let mut present = Vec::with_capacity(paths.len());
        let mut iter = paths.into_iter();
        for batch in kept {
            let flags = batch.unwrap_or_else(|| Ok(Vec::new()))?;
            for keep in flags {
                if let Some(path) = iter.next()
                    && keep
                {
                    present.push(path);
                }
            }
        }
        Ok(present)
    }

    /// A repository for repeated diffs. Hold the folder until the last diff has ended, so Git
    /// refreshes only the private index, even when the checkout has no index yet.
    pub fn for_diff(&self) -> fastgate_diag::Result<(tempfile::TempDir, Self)> {
        let (folder, _) = self.scratch_index()?;
        let mut repo = self.clone();
        repo.index = Some(folder.path().join("index"));
        Ok((folder, repo))
    }

    /// A temporary folder holding a copy of the index in use, as `index`. `git diff` refreshes the
    /// file times in the index it reads and writes it back, even with optional locks off, so the
    /// changes are read from the copy and the checkout's own index is never written or locked. git
    /// replaces an index by renaming a new file over it, so the copy is always a whole index. The
    /// copy keeps the index's modification time, because git compares a file no older than its index
    /// by content: with a newer time, a same-size edit in the second the index was written would
    /// look unchanged. With no index yet the copy is absent, which git reads as an empty index.
    /// A copy that would have git read many files again is a refreshed one: see [`refreshed`].
    /// With it comes what the index file was while it was copied, or `None` when it changed then.
    fn scratch_index(
        &self,
    ) -> fastgate_diag::Result<(
        tempfile::TempDir,
        Option<fastgate_base::fs::inspect::Identity>,
    )> {
        let failed =
            |what: &str, e: std::io::Error| fail(&codes::git::GIT_FAILED, format!("{what}: {e}"));
        let dir =
            tempfile::tempdir().map_err(|e| failed("no temporary folder for the index", e))?;
        let source = self.index_file();
        let before = self.index_identity();
        let copy = dir.path().join("index");
        let copied = std::fs::copy(&source, &copy).and_then(|_| {
            let time = std::fs::metadata(&source)?.modified()?;
            std::fs::File::options()
                .write(true)
                .open(&copy)?
                .set_modified(time)
        });
        let read_from = before.filter(|before| self.index_identity().as_ref() == Some(before));
        match copied {
            Ok(()) => {
                if let Some(index) = &read_from {
                    let _ = refreshed::refresh(&self.top, index, &copy);
                }
                Ok((dir, read_from))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((dir, None)),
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

    /// The same, or `None` for the list of ignored warnings too, which no check reads.
    fn read_by_checks<'a>(&self, path: &'a str) -> Option<&'a str> {
        self.relative(path).filter(|own| *own != IGNORED)
    }
}

/// Checks whether each path exists on disk sequentially, confirming missing paths have no non-dir
/// ancestor.
fn check_on_disk(root: &std::path::Path, paths: Vec<String>) -> fastgate_diag::Result<Vec<String>> {
    let mut present = Vec::with_capacity(paths.len());
    for path in paths {
        if inspect_on_disk(root, &path)? {
            present.push(path);
        }
    }
    Ok(present)
}

fn inspect_on_disk(root: &std::path::Path, path: &str) -> fastgate_diag::Result<bool> {
    match std::fs::symlink_metadata(root.join(path)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            confirm_missing(root, path).map_err(|e| {
                fail(
                    &codes::git::GIT_FAILED,
                    format!("`{path}` could not be inspected: {e}"),
                )
            })?;
            Ok(false)
        }
        Err(e) => Err(fail(
            &codes::git::GIT_FAILED,
            format!("`{path}` could not be inspected: {e}"),
        )),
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
pub fn in_a_checkout(root: &Path) -> bool {
    place::top(root).is_some()
}
