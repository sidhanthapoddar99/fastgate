//! What a checkout contains right now: every file that Git tracks or would add.
//!
//! One look lists the files, hashes those whose revision moved since the last look, and keeps the
//! result in one index file for each checkout. A caller trusts a look only after [`Files::again`]
//! says that nothing moved since, because a file can change while the others are read.

mod changes;
pub(crate) mod everything;
mod git;
mod handoff;
pub mod ignored;
mod list;
mod moves;
mod named;
mod opens;
mod owners;
mod pool;
mod project;
mod scan;
mod seen;
mod stamp;
mod store;
mod untracked;

pub use changes::Changed;
pub use git::HEAD_LOG;
pub use moves::{Move, Moves};
pub use opens::Opens;
pub use seen::Kind;

use crate::Unkeyable;
use crate::declared::{Owned, Scopes, from_project};
use crate::input::{InputKind, InputStamp};
use crate::key::feed;
use fastgate_base::path::canonical;
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Compiled;
use git::Tree;
use list::list;
use owners::Owners;
use scan::{Table, look, scan};
use seen::Look;
use sha2::{Digest, Sha256};
use stamp::unreadable;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Instant, SystemTime};

/// An index is written again only when this many rows of it are out of date, because reading a few
/// files costs less than writing every row.
const STALE: usize = 100;

/// Why a look gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Stop {
    Late,
    Refused(String),
}

impl From<Stop> for Unkeyable {
    fn from(stop: Stop) -> Self {
        Self::new(match stop {
            Stop::Late => "could not finish looking at the checkout's files in time".into(),
            Stop::Refused(why) => why,
        })
    }
}

/// One file's part of the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileState {
    pub kind: Kind,
    pub executable: bool,
    /// What stands for the content. All zeros for an absent file.
    pub digest: [u8; 32],
}

/// The files of a whole checkout, also those above a project that lies in one of its folders.
/// Paths are relative to the checkout's top.
pub struct Files {
    repo: Repo,
    scopes: Option<Arc<Scopes>>,
    root: PathBuf,
    /// The folder of the indexes.
    folder: PathBuf,
    exclude: fastgate_workspace::config::FastIgnore,
    heads: Vec<git::Head>,
    index: [u8; 32],
    /// The checkout and its submodules.
    trees: Vec<Tree>,
    nested: BTreeSet<String>,
    table: Table,
    /// Which rules decide whose each listed file is, once somebody asked.
    owners: OnceLock<Arc<Owners>>,
    links: OnceLock<Vec<(usize, Option<PathBuf>)>>,
    whole: OnceLock<[u8; 32]>,
    named: named::Named,
    /// The look extended to each target's whole reach last made from this one, which the look
    /// of the moment after extends from.
    widened: Mutex<BTreeMap<String, Arc<Files>>>,
    /// The index this look began with, or for a look that found a move, the one its earlier look
    /// began with.
    kept: Option<Kept>,
    /// How many files this look read.
    hashed: usize,
    /// How many rows this look read that the index on disk lacks.
    unwritten: usize,
}

/// What the index on disk said, for the questions about what changed.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    written: SystemTime,
    table: Table,
}

impl Files {
    /// Looks at the checkout of `repo`. `folder` holds the index of each checkout. `exclude` is
    /// the project rules. Scoped looks omit incidental bytes. A checkout-wide look keeps
    /// ordinary files until each target restores its declared reads.
    pub fn look(
        repo: &Repo,
        folder: &Path,
        exclude: &fastgate_workspace::config::FastIgnore,
        until: Instant,
    ) -> Result<Self, Unkeyable> {
        Self::look_with(repo, folder, exclude, until, None, false)
    }

    /// As [`Files::look`]. When a later look confirms every answer of this one, `confirmed` lets
    /// it start from the listing that a reader before it made.
    pub(crate) fn look_with(
        repo: &Repo,
        folder: &Path,
        exclude: &fastgate_workspace::config::FastIgnore,
        until: Instant,
        scopes: Option<Arc<Scopes>>,
        confirmed: bool,
    ) -> Result<Self, Unkeyable> {
        let root =
            canonical(&repo.top).map_err(|why| unreadable(&repo.top.to_string_lossy(), &why))?;
        let index = store::path(folder, &root, exclude);
        let look = Look {
            first: confirmed,
            ..look(&root, exclude, until)
        };
        let (kept, list) = thread::scope(|threads| {
            let kept = threads.spawn(|| store::read(&index, &root));
            let list = list(repo, &look);
            (kept.join().expect("an index of any form can be read"), list)
        });
        #[cfg(test)]
        tests::after_index_read();
        let mut list = list?;
        let empty = Table::default();
        let was = kept.as_ref().map_or(&empty, |kept| &kept.table);
        let (scan, owners) = scan(look, &mut list, was, (scopes.clone(), None))?;
        let wrote = kept.is_none() || scan.stale > STALE;
        if wrote {
            // A lost index costs time and never an answer.
            let was = kept.as_ref().map(|kept| &kept.table);
            let _ = store::write_keeping(&index, &root, &scan, was);
        }
        let (hashed, unwritten) = (scan.read, if wrote { 0 } else { scan.stale });
        fastgate_base::trace::record_files_hashed(hashed as u64);
        Ok(Self {
            repo: repo.clone(),
            scopes,
            root,
            folder: folder.into(),
            exclude: exclude.clone(),
            heads: list.heads,
            index: list.index,
            trees: list.trees,
            nested: list.nested,
            table: scan.finish()?,
            owners,
            links: OnceLock::new(),
            whole: OnceLock::new(),
            named: Default::default(),
            widened: Mutex::default(),
            kept,
            hashed,
            unwritten,
        })
    }

    /// The checkout's top, resolved.
    pub fn exclusions(&self) -> &fastgate_workspace::config::FastIgnore {
        &self.exclude
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The digest of what Git has staged, also in submodules. With the files and the commit of
    /// HEAD it settles every answer of `git status` and `git diff`.
    pub fn staged(&self) -> [u8; 32] {
        self.index
    }

    /// Why nothing can stand for a listed path, such as a repository of its own that Git found, or
    /// a link to a folder outside the checkout. Whoever needs such a path has no key.
    pub fn refused(&self) -> impl Iterator<Item = (&Path, &str)> {
        let refused = self.table.refused.iter();
        refused.map(|(path, why)| (Path::new(path), why.as_str()))
    }

    /// The folders in this checkout that are repositories of their own.
    pub(crate) fn nested(&self) -> &BTreeSet<String> {
        &self.nested
    }

    /// The digest of the files that `keep` accepts. A refused path is not in it, so ask
    /// [`Files::refused`] too.
    pub fn digest(&self, keep: &dyn Fn(&Path) -> bool) -> [u8; 32] {
        self.digest_opening(keep, None)
    }

    /// The same, where only the files that `opens` holds count by content and each other one by its
    /// name. What a link leads to always counts.
    pub(crate) fn digest_opening(
        &self,
        keep: &dyn Fn(&Path) -> bool,
        opens: Option<&Opens>,
    ) -> [u8; 32] {
        let mut hash = Sha256::new();
        for (path, seen) in self.table.rows() {
            // A deleted file is like one that was never there, so a commit of the deletion keeps
            // the digest.
            let Some(seen) = seen.filter(|seen| seen.kind != Kind::Absent) else {
                continue;
            };
            if keep(Path::new(path)) {
                let named = seen.kind == Kind::File
                    && opens.is_some_and(|opens| !opens.holds(Path::new(path)));
                let (state, digest) = match named {
                    true => ([seen.kind as u8, 0], [0; 32]),
                    false => ([seen.kind as u8, u8::from(seen.executable)], seen.digest),
                };
                feed(&mut hash, path.as_bytes(), &digest);
                hash.update(state);
            }
        }
        hash.finalize().into()
    }

    /// The digest of the revision of each file that `keep` accepts. Unlike the content's, it moves
    /// when an edit is undone, and it never holds in another checkout.
    pub fn revisions(&self, keep: &dyn Fn(&Path) -> bool) -> [u8; 32] {
        let mut hash = Sha256::new();
        for (path, seen) in self.table.rows() {
            if let Some(seen) = seen
                && keep(Path::new(path))
            {
                feed(&mut hash, path.as_bytes(), &seen.digest);
                for number in seen.revision().into_iter().flatten() {
                    hash.update(number.to_le_bytes());
                }
            }
        }
        hash.finalize().into()
    }

    /// The digest of every file, made once.
    pub fn whole(&self) -> [u8; 32] {
        *self.whole.get_or_init(|| self.digest(&|_| true))
    }

    /// The file at `path`, or `None` when Git would not list it. A tracked file that is gone from
    /// disk is [`Kind::Absent`].
    pub fn file(&self, path: &Path) -> Option<FileState> {
        let path = fastgate_base::path::slashes(path)?;
        self.table.at(&path).map(|seen| FileState {
            kind: seen.kind,
            executable: seen.executable,
            digest: seen.digest,
        })
    }

    /// Whether Git lists `path`, relative to the checkout's top: tracked, or a file it would add.
    /// It holds also for a file whose content this look did not read.
    pub fn lists(&self, path: &Path) -> bool {
        let path = fastgate_base::path::slashes(path);
        path.is_some_and(|path| self.table.position(&path).is_some())
    }

    /// What stands for the content of the file at `path` as an input of the given `kind`, or `None`
    /// when Git lists no file there.
    pub(crate) fn stamp(
        &self,
        path: &Path,
        kind: InputKind,
        late: Option<Instant>,
    ) -> Result<Option<InputStamp>, Unkeyable> {
        let Some(text) = fastgate_base::path::slashes(path) else {
            return Ok(None);
        };
        if let Some(why) = self.table.refused.get(&text) {
            return Err(Unkeyable::new(why.clone()));
        }
        let Some(index) = self.table.position(&text) else {
            return Ok(None);
        };
        // A tool can name a file after the scoped scan omitted its bytes.
        // Read it with the same fingerprint and revision as a wider scan.
        let seen = match (self.table.seen[index], late) {
            (None, Some(until)) if self.is_scoped() && !fastgate_base::forbidden(path) => {
                let hint = self.kept.as_ref().and_then(|kept| kept.table.at(&text));
                Some(look(&self.root, &self.exclude, until).at(&text, hint.as_ref())?)
            }
            (seen, _) => seen,
        };
        let seen = seen.filter(|seen| seen.kind != Kind::Absent);
        Ok(
            seen.map(|seen| {
                InputStamp::listed((path.into(), kind), seen.sealed(), seen.revision())
            }),
        )
    }

    /// Where `path` stands in the list.
    pub(crate) fn place(&self, path: &str) -> Option<usize> {
        self.table.position(path)
    }

    /// Whether a listed file lies in the folder at `path`.
    pub fn holds_folder(&self, path: &Path) -> bool {
        !self.listed_under(path).is_empty()
    }

    /// Each listed file, by its path from the project's folder, with what stands for its content and
    /// its kind as an input's stamp has it: `None` for one that this look did not read, and zeros
    /// for one that is gone from the disk.
    pub(crate) fn contents(&self) -> impl Iterator<Item = (Cow<'_, Path>, Option<[u8; 32]>)> {
        let prefix = self.prefix();
        self.table.rows().map(move |(path, seen)| {
            let content = seen.map(|seen| match seen.kind {
                Kind::Absent => [0; 32],
                _ => seen.sealed(),
            });
            (from_project(Path::new(path), prefix), content)
        })
    }

    /// Each listed file kept by `keep` (on its checkout-relative path), mapped to its
    /// project-relative slash path and sealed digest. Returns `None` if any kept file lacks a
    /// digest in this look.
    pub(crate) fn counted_rows(
        &self,
        keep: impl Fn(&Path) -> bool,
    ) -> Option<BTreeMap<String, [u8; 32]>> {
        let prefix = self.prefix();
        let mut out = BTreeMap::new();
        for (path, seen) in self.table.rows() {
            if !keep(Path::new(path)) {
                continue;
            }
            let seen = seen?;
            let digest = match seen.kind {
                Kind::Absent => [0; 32],
                _ => seen.sealed(),
            };
            let rel = from_project(Path::new(path), prefix);
            let name = fastgate_base::path::slashes(&rel)?;
            out.insert(name, digest);
        }
        Some(out)
    }

    /// Every listed path, relative to the checkout's top, sorted.
    pub(crate) fn listed(&self) -> &[String] {
        &self.table.paths
    }

    /// The listed paths below the folder at `path`, relative to the checkout's top, read from the
    /// sorted list without a walk.
    pub(crate) fn listed_under(&self, path: &Path) -> &[String] {
        let Some(path) = fastgate_base::path::slashes(path) else {
            return &[];
        };
        let start = path + "/";
        let paths = &self.table.paths;
        let from = paths.partition_point(|known| known.as_str() < start.as_str());
        let count = paths[from..].partition_point(|known| known.starts_with(&start));
        &paths[from..from + count]
    }

    /// The whole paths of what Git lists below the folder at the whole path `folder`.
    pub fn under(&self, folder: &Path) -> Vec<PathBuf> {
        let own = folder.strip_prefix(&self.root);
        let listed = own.map_or(&[][..], |folder| self.listed_under(folder));
        listed.iter().map(|path| self.root.join(path)).collect()
    }

    /// The scoped scan omits regular files but always identifies links.
    /// Index the link rows once for all the targets sharing this look.
    pub(crate) fn listed_links(&self) -> impl Iterator<Item = (&str, Option<&Path>)> {
        let links = self.links.get_or_init(|| {
            self.table
                .seen
                .iter()
                .enumerate()
                .filter_map(|(i, row)| {
                    let link = row.as_ref().filter(|s| s.kind == Kind::Link)?;
                    let folder = if link.behind.is_none() {
                        self.linked_folder(Path::new(&self.table.paths[i]))
                    } else {
                        None
                    };
                    Some((i, folder))
                })
                .collect()
        });
        links
            .iter()
            .map(|(i, folder)| (self.table.paths[*i].as_str(), folder.as_deref()))
    }

    /// Each listed link that leads to a folder of this checkout: where the link is, and the
    /// folder, both relative to its top.
    pub(crate) fn folder_links(&self) -> Vec<(PathBuf, PathBuf)> {
        self.listed_links()
            .filter_map(|(path, folder)| Some((PathBuf::from(path), folder?.to_owned())))
            .collect()
    }

    /// The physical checkout directory behind a link, relative to its top.
    pub(crate) fn linked_folder(&self, link: &Path) -> Option<PathBuf> {
        let real = canonical(self.root.join(link))
            .ok()
            .filter(|real| real.is_dir())?;
        Some(real.strip_prefix(&self.root).ok()?.to_owned())
    }

    /// Whether this snapshot was taken for the union of specific test boundaries.
    pub fn is_scoped(&self) -> bool {
        self.scopes.is_some()
    }

    pub(crate) fn covers_target(&self, target: &str) -> bool {
        self.scopes
            .as_ref()
            .is_some_and(|scopes| scopes.covers(target))
    }

    /// Whether this look holds the bytes of every listed file in `target`'s whole reach: a look of
    /// the whole checkout does.
    pub(crate) fn covers_whole(&self, target: &str) -> bool {
        self.scopes
            .as_ref()
            .is_none_or(|scopes| scopes.covers_whole(target))
    }

    /// The look extended to `target`'s whole reach that was last made from this one.
    pub(crate) fn widened(&self, target: &str) -> Option<Arc<Files>> {
        let widened = self.widened.lock().unwrap_or_else(PoisonError::into_inner);
        widened.get(target).cloned()
    }

    /// Keeps `wide`, made from this look for `target`, for the moment after to extend from.
    pub(crate) fn keep_widened(&self, target: &str, wide: &Arc<Files>) {
        let mut widened = self.widened.lock().unwrap_or_else(PoisonError::into_inner);
        widened.insert(target.to_owned(), Arc::clone(wide));
    }

    pub(crate) fn repo(&self) -> &Repo {
        &self.repo
    }

    /// The project's folder, relative to the checkout's top.
    pub(crate) fn prefix(&self) -> &Path {
        Path::new(&self.repo.prefix)
    }

    /// Whether Git listed this path only as a candidate to add.
    pub(crate) fn is_untracked(&self, name: &str) -> bool {
        self.trees[0].untracked.contains(name)
    }

    /// The paths Git listed only as candidates to add, relative to the checkout.
    pub(crate) fn untracked(&self) -> &BTreeSet<String> {
        &self.trees[0].untracked
    }

    /// What Git says of a listed path. Only the checkout's own candidates to add are kept, so a
    /// file that a submodule's Git would add counts as tracked.
    pub(crate) fn tracking(&self, name: &str) -> Tracking {
        Tracking::of(self.is_untracked(name))
    }

    /// Which of the listed files, by its place in the list, leads to the targets of `owned`.
    pub(crate) fn given(
        &self,
        owned: &Arc<Owned>,
        until: Instant,
    ) -> Result<impl Fn(usize) -> bool + use<>, Unkeyable> {
        let given = match owned.nothing() {
            true => None,
            false => Some(self.owners(owned.compiled(), until)?.given(owned)),
        };
        Ok(move |at| given.as_ref().is_some_and(|given| given(at)))
    }

    /// The listed files that `keep` keeps, which hears the rules that decide whose each is.
    pub(crate) fn decided(
        &self,
        compiled: &Compiled,
        keep: impl Fn(&Path, &[usize]) -> bool,
        until: Instant,
    ) -> Result<BTreeSet<PathBuf>, Unkeyable> {
        let owners = self.owners(compiled, until)?;
        let files = self.paths().enumerate();
        let kept = files.filter(|(at, path)| keep(path, owners.deciding(*at)));
        Ok(kept.map(|(_, path)| path.to_owned()).collect())
    }

    fn owners(&self, compiled: &Compiled, until: Instant) -> Result<Arc<Owners>, Stop> {
        let list = (&self.table.paths, &self.trees[0].untracked);
        let owners = Owners::of((compiled, self.prefix()), list, self.owners.get(), until)?;
        // A look with a scope of its own kept them already.
        let _ = self.owners.set(Arc::clone(&owners));
        Ok(owners)
    }

    /// A shared scoped look leaves unneeded regular files without a digest.
    pub(crate) fn listed_kinds(&self) -> impl Iterator<Item = (&str, Option<Kind>)> {
        self.table
            .rows()
            .map(|(name, seen)| (name, seen.map(|seen| seen.kind)))
    }

    /// The project paths from this checkout's own index. Warnings use these
    /// names instead of spawning Git again. A submodule contributes its entry.
    pub fn tracked(&self) -> Vec<String> {
        let loose = &self.trees[0].untracked;
        let inside = |name: &&String| {
            !loose.contains(*name)
                && (self.nested.is_empty()
                    || !Path::new(name)
                        .ancestors()
                        .skip(1)
                        .filter_map(Path::to_str)
                        .any(|p| self.nested.contains(p)))
        };
        let names = self.table.paths.iter().chain(&self.nested).filter(inside);
        let own = names.filter_map(|path| path.strip_prefix(&self.repo.prefix));
        let mut paths = own.map(str::to_owned).collect::<Vec<_>>();
        if !self.nested.is_empty() {
            paths.sort_unstable();
            paths.dedup();
        }
        paths
    }

    /// Every listed path, sorted, with the deleted ones.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.table.rows().map(|(path, _)| Path::new(path))
    }

    /// The files that count by size and time alone, because they may hold credentials. They keep
    /// another checkout from sharing the key, so a message should name them.
    pub fn unopened(&self) -> Vec<PathBuf> {
        self.those(|_, seen| seen.unopened)
    }

    /// Whether this look left any refused path or any non-forbidden path matching `relevant` under
    /// `dir` (relative to `root`, `/` separated, or `""` for the whole checkout) unhashed.
    pub fn has_omitted_under(&self, dir: &str, relevant: impl Fn(&str) -> bool) -> bool {
        if !self.table.has_omitted && self.table.refused.is_empty() {
            return false;
        }
        let start = if dir.is_empty() {
            0
        } else {
            self.table.paths.partition_point(|path| path.as_str() < dir)
        };
        for (path, seen) in self.table.paths[start..]
            .iter()
            .zip(self.table.seen[start..].iter())
        {
            if !dir.is_empty()
                && path != dir
                && !path
                    .strip_prefix(dir)
                    .is_some_and(|rest| rest.starts_with('/'))
            {
                if path.as_str() > dir && !path.starts_with(dir) {
                    break;
                }
                continue;
            }
            if seen.is_none()
                && !fastgate_base::forbidden(Path::new(path))
                && (self.table.refused.contains_key(path) || relevant(path))
            {
                return true;
            }
        }
        false
    }

    /// How many files this look read. A file whose revision the index knows is not read.
    pub fn hashed(&self) -> usize {
        self.hashed
    }
}

#[cfg(test)]
pub(crate) mod tests;
