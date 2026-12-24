//! A shared recipe can read an input and then put it back. Compare revisions,
//! including those of directories where a temporary name could have vanished.
//! All evidence here lives only for this invocation.
//!
//! Across the steps every stamp counts, because only a folder's stamp shows a counted entry made
//! and removed meanwhile. At the handoff, after the steps ended, a folder counts by its name
//! alone: the file rows already hold every entry the pass counts, and a temporary entry can no
//! longer reach the steps' outputs, while an uncounted one, such as a log another target writes,
//! must not stop a consumer. In the same way an installed package folder keeps its stamp across
//! the steps, which can make and remove a module in it, and counts by its entries at the handoff,
//! where a program that imported the package may since have written a bytecode cache inside it.

mod installed;
mod unindexed;

#[cfg(test)]
pub(crate) use installed::MOST_ENTRIES;
pub use unindexed::Unindexed;

use super::ignored::{Entries, Ignored};
use super::stamp::Stamp;
use super::{Files, Kind};
use crate::Unkeyable;
use crate::input::InputStamp;
use crate::key::feed;
use fastgate_base::fs::{file, link, windows_rules::Input};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

// Hundreds of leaves may retain a proof. Drop spare path capacity and
// one machine word per key when moving the sorted rows out of a look.
type Rows = BTreeMap<Box<Path>, [u8; 32]>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preparation {
    files: Rows,
    directories: Rows,
    /// The installed package folders among `files`, each by its entries, which stand in for its
    /// stamp at the handoff. See [`installed`].
    handoff: Rows,
    /// The folders of declared reads that hold no counted file, such as the folder a missing read
    /// would sit in, or an empty one below a `**` read. They count across the steps, where a read
    /// may meet a file made and removed in them, and not at the handoff, where the file rows hold
    /// every file a read reaches.
    routes: Rows,
}

fn path_id(path: &Path) -> [u8; 16] {
    let hash = Sha256::digest(path.as_os_str().as_encoded_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&hash[..16]);
    id
}

impl Preparation {
    /// Whether it holds the stamp of `folder`, relative to the checkout's top.
    pub fn observes(&self, folder: &Path) -> bool {
        self.directories.contains_key(folder) || self.routes.contains_key(folder)
    }

    /// The worker can compare this proof without receiving any file names. It holds each
    /// folder by its name alone: the handoff comes after the steps ended.
    pub fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new_with_prefix(b"fastgate-preparation-v2\0");
        hash.update((self.files.len() as u64).to_le_bytes());
        for (name, revision) in self.handed() {
            feed(&mut hash, name.as_os_str().as_encoded_bytes(), revision);
        }
        hash.update((self.directories.len() as u64).to_le_bytes());
        for name in self.directories.keys() {
            feed(&mut hash, name.as_os_str().as_encoded_bytes(), &[]);
        }
        hash.finalize().into()
    }

    /// Feeds the file rows of [`Self::digest`] into `hash`, but not the paths that `leaves_out`
    /// accepts. The folders' names stay out: every file and every empty folder that counts has a row
    /// or a name in the key, and a folder that a build tool made can lie in another new one.
    pub fn feed_beside(&self, hash: &mut Sha256, leaves_out: &dyn Fn(&Path) -> bool) {
        for (name, revision) in self.handed().filter(|(name, _)| !leaves_out(name)) {
            feed(hash, name.as_os_str().as_encoded_bytes(), revision);
        }
    }

    /// Whether every file and folder that `leaves_out` does not accept is what it was in `before`,
    /// also a folder in which something came and went.
    pub fn moved_only_in(&self, before: &Self, leaves_out: &dyn Fn(&Path) -> bool) -> bool {
        [
            (&before.files, &self.files),
            (&before.directories, &self.directories),
            (&before.handoff, &self.handoff),
            (&before.routes, &self.routes),
        ]
        .into_iter()
        .all(|(was, now)| {
            let was = was.iter().filter(|(path, _)| !leaves_out(path));
            was.eq(now.iter().filter(|(path, _)| !leaves_out(path)))
        })
    }

    /// Whether the coordinator's index `bytes` holds `path`.
    pub fn indexed(bytes: &[u8], path: &Path) -> bool {
        let id = path_id(path);
        let rows = bytes.as_chunks::<{ Self::ROW }>().0.iter();
        rows.into_iter().any(|row| row[..16] == id)
    }

    /// The file rows as the handoff counts them.
    fn handed(&self) -> impl Iterator<Item = (&Path, &[u8; 32])> {
        let files = self.files.iter();
        files.map(|(name, revision)| (name.as_ref(), self.handoff.get(name).unwrap_or(revision)))
    }

    /// How many files and folders the proof holds.
    pub fn rows(&self) -> usize {
        self.files.len() + self.directories.len()
    }

    // Only used to explain an already rejected handoff. Never put
    // names on disk or use these short fingerprints to accept a job.
    pub const MAX_DETAILS: usize = 8 << 20;
    pub const ROW: usize = 48;

    /// As in [`Self::digest`], a folder's row holds no stamp.
    fn details(&self) -> impl Iterator<Item = (&Path, [u8; 16], &[u8])> {
        let files = self
            .handed()
            .map(|(path, revision)| (path, path_id(path), &revision[..16]));
        let folders = self
            .directories
            .keys()
            .map(|path| (path.as_ref(), path_id(path), &[0; 16][..]));
        files.chain(folders)
    }

    /// The index a worker names changed paths from, or why there is none. `remaining` is what
    /// is left of the run's budget for all indexes.
    pub fn worker_details(&self, remaining: &mut usize) -> Result<Vec<u8>, Unindexed> {
        let rows = self.rows();
        let size = rows.saturating_mul(Self::ROW);
        if size > Self::MAX_DETAILS {
            return Err(Unindexed::Large { rows });
        }
        *remaining = remaining.checked_sub(size).ok_or(Unindexed::Spent {
            rows,
            left: *remaining,
        })?;
        let mut bytes = Vec::with_capacity(size);
        let mut parent = None;
        let mut parent_id = [0; 16];
        for (name, id, revision) in self.details() {
            if parent != name.parent() {
                parent = name.parent();
                parent_id = parent.map(path_id).unwrap_or_default();
            }
            bytes.extend_from_slice(&id);
            bytes.extend_from_slice(revision);
            bytes.extend_from_slice(&parent_id);
        }
        Ok(bytes)
    }

    pub fn worker_changes(&self, bytes: &[u8]) -> (Vec<PathBuf>, usize) {
        // An installed package can supply the same revision twice, as an
        // installation record and as the parent of its manifest. Match rows
        // one for one before counting changed paths.
        let mut old = BTreeMap::new();
        for row in bytes.as_chunks::<{ Self::ROW }>().0 {
            let mut id = [0; 16];
            id.copy_from_slice(&row[..16]);
            let (count, _) = old
                .entry((id, &row[16..32]))
                .or_insert((0usize, &row[32..]));
            *count += 1;
        }
        let mut paths = BTreeSet::new();
        let mut parents = BTreeSet::new();
        let mut current = BTreeMap::new();
        for (name, id, revision) in self.details() {
            current.insert(id, name);
            if let Some((count, _)) = old.get_mut(&(id, revision))
                && *count > 0
            {
                *count -= 1;
                continue;
            }
            paths.insert(name);
            parents.extend(name.ancestors().skip(1));
        }
        let mut removed = BTreeSet::new();
        for ((id, _), (count, parent)) in old {
            if count == 0 {
                continue;
            }
            if let Some(&name) = current.get(&id) {
                paths.insert(name);
                parents.extend(name.ancestors().skip(1));
            } else {
                removed.insert(id);
                // A removal already explains its surviving parent's revision.
                if let Some(&name) = current.get(parent) {
                    parents.extend(name.ancestors());
                }
            }
        }
        (children(paths, parents), removed.len())
    }

    /// For `paths`, which [`Self::worker_changes`] named from the coordinator's index `bytes`, the
    /// outermost folder of each, itself included, that this proof holds and that index does not:
    /// a folder that appeared after the coordinator's look, with what it holds.
    pub fn new_folders<'p>(&self, bytes: &[u8], paths: &'p [PathBuf]) -> BTreeSet<&'p Path> {
        let old: BTreeSet<&[u8]> = (bytes.as_chunks::<{ Self::ROW }>().0.iter())
            .map(|row| &row[..16])
            .collect();
        let new = |folder: &&Path| {
            !folder.as_os_str().is_empty()
                && self.directories.contains_key(*folder)
                && !old.contains(&path_id(folder)[..])
        };
        (paths.iter())
            .filter_map(|path| path.ancestors().filter(new).last())
            .collect()
    }

    /// Count unique changes across consumers without returning old names.
    pub fn changes<'a>(
        pairs: impl IntoIterator<Item = (&'a Self, &'a Self)>,
    ) -> (Vec<PathBuf>, usize) {
        let mut paths = BTreeSet::new();
        let mut parents = BTreeSet::new();
        let mut removed = BTreeSet::new();
        for (before, after) in pairs {
            for (old, new) in [
                (&before.files, &after.files),
                (&before.directories, &after.directories),
                (&before.handoff, &after.handoff),
                (&before.routes, &after.routes),
            ] {
                for (name, revision) in new {
                    if old.get(name) != Some(revision) {
                        paths.insert(name.as_ref());
                        parents.extend(name.ancestors().skip(1));
                    }
                }
                for name in old.keys().filter(|name| !new.contains_key(*name)) {
                    removed.insert(name.as_ref());
                    parents.extend(name.ancestors().skip(1));
                }
            }
        }
        // Prefer a changed child over its parent. A directory that moved
        // alone is evidence of a transient child in its own right.
        removed.retain(|name| !paths.contains(name));
        (children(paths, parents), removed.len())
    }

    /// A proof of these files alone, each with the same revision.
    #[cfg(test)]
    pub(crate) fn of_files<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let files = names.into_iter().map(|n| (Path::new(n).into(), [0; 32]));
        Self {
            files: files.collect(),
            directories: Rows::new(),
            handoff: Rows::new(),
            routes: Rows::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn changed(&self, after: &Self) -> (Vec<PathBuf>, usize) {
        Self::changes([(self, after)])
    }
}

fn children<'a>(paths: BTreeSet<&'a Path>, parents: BTreeSet<&'a Path>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|path| !parents.contains(path))
        .map(|path| {
            if path.as_os_str().is_empty() {
                ".".into()
            } else {
                path.to_owned()
            }
        })
        .collect()
}

/// Shared by all leaves using the same listing moment. A later look may
/// borrow the same file index, but must take new directory observations.
#[derive(Default)]
pub(crate) struct Directories {
    collapsed: OnceLock<Result<BTreeSet<PathBuf>, Unkeyable>>,
    seen: Mutex<Rows>,
    /// Installed package folders, each listed once for every consumer of the moment.
    packages: Mutex<BTreeMap<Box<Path>, Option<[u8; 32]>>>,
}

impl Directories {
    pub(crate) fn capture(
        &self,
        files: &Files,
        entries: &Entries,
        ignored: &Ignored,
        (opens, scope): (impl Fn(&Path) -> bool, Option<&crate::declared::Scopes>),
        stamps: &[InputStamp],
        until: Instant,
    ) -> Result<Preparation, Unkeyable> {
        let _timer = fastgate_base::trace::span("cache_preparation_stamps");
        let collapsed = self
            .collapsed
            .get_or_init(|| collapsed(files, entries, until));
        let mut directories: BTreeSet<_> = collapsed
            .as_ref()
            .map_err(Clone::clone)?
            .iter()
            .filter(|dir| scope.is_none_or(|scope| scope.candidate_parent(dir)))
            .cloned()
            .collect();
        let mut rows = listed(files, opens, until)?;
        for (name, revision) in &ignored.revisions {
            rows.insert(Path::new(name).into(), *revision);
        }
        let mut handoff = Rows::new();
        for name in ignored.installed.keys() {
            remaining(until)?;
            if !name.starts_with("../") {
                let path = files.root.join(name);
                let revision = Stamp::revision(&path).ok_or_else(unavailable)?;
                rows.insert(Path::new(name).into(), revision);
                if let Some(entries) = self.package(&path, until)? {
                    handoff.insert(Path::new(name).into(), entries);
                }
            }
        }
        directories.extend(ignored.visited.iter().map(PathBuf::from));
        let project = files.root.join(&files.repo.prefix);
        add_stamps(&mut rows, stamps, &project, files.root());
        for name in rows.keys().filter(|p| !p.starts_with("..")) {
            for parent in name.ancestors().skip(1) {
                if !directories.contains(parent) {
                    directories.insert(parent.to_owned());
                }
            }
        }
        // A tracked file can keep a directory in Git even when all
        // possible scratch entries are excluded. Keep the file proof.
        if !files.exclude.is_empty() {
            let stamped = |path: &Path| {
                rows.contains_key(path) && files.file(path).is_some_and(|f| f.kind == Kind::File)
            };
            directories.retain(|dir| {
                !files.exclude.excludes_new_children(dir, stamped)
                    || scope.is_some_and(|s| s.restores_children(dir))
            });
        }
        // An empty folder a read counts stays, also below a tree the project leaves out, because
        // the key holds its name.
        for name in ignored.counted().keys().filter(|name| name.ends_with('/')) {
            directories.insert(name.trim_end_matches('/').into());
        }
        // Explicit reads reach through project exclusions, even when the
        // declared file is absent or a glob has no matches at either look.
        let routes = ignored.read_parents.keys().map(PathBuf::from);
        let routes = routes.filter(|dir| !directories.contains(dir)).collect();
        let routes = self.observe(files.root(), routes, until)?;
        let directories = self.observe(files.root(), directories, until)?;
        Ok(Preparation {
            files: rows,
            directories,
            handoff,
            routes,
        })
    }

    fn observe(
        &self,
        root: &Path,
        dirs: BTreeSet<PathBuf>,
        until: Instant,
    ) -> Result<Rows, Unkeyable> {
        let mut seen = self.seen.lock().map_err(|_| unavailable())?;
        let mut rows = Rows::new();
        for path in dirs {
            remaining(until)?;
            if fastgate_base::forbidden(&path) || path.starts_with(".git") {
                continue;
            }
            let stamp = if let Some(stamp) = seen.get(path.as_path()) {
                *stamp
            } else {
                let stamp = Stamp::revision(&root.join(&path)).ok_or_else(unavailable)?;
                seen.insert(path.clone().into_boxed_path(), stamp);
                stamp
            };
            rows.insert(path.into_boxed_path(), stamp);
        }
        Ok(rows)
    }
}

fn listed(files: &Files, opens: impl Fn(&Path) -> bool, until: Instant) -> Result<Rows, Unkeyable> {
    let mut rows = Rows::new();
    for (name, seen) in files.table.rows() {
        remaining(until)?;
        let Some(seen) = seen.filter(|row| row.kind != Kind::Absent) else {
            continue;
        };
        let path = Path::new(name);
        if !opens(path) {
            continue;
        }
        let mut hash = Sha256::new();
        for number in seen.revision().into_iter().flatten() {
            hash.update(number.to_le_bytes());
        }
        if seen.kind == Kind::Link {
            let full = files.root.join(path);
            link::trace_within(
                &files.root,
                &full,
                |_, _| true,
                |at, meta, _| {
                    let Ok(id) = file::id_with_metadata(at, meta) else {
                        return false;
                    };
                    for n in Stamp::new(meta, id).numbers() {
                        hash.update(n.to_le_bytes());
                    }
                    true
                },
            )
            .ok_or_else(unavailable)?;
        }
        rows.insert(path.into(), hash.finalize().into());
    }
    Ok(rows)
}

fn add_stamps(rows: &mut Rows, stamps: &[InputStamp], project: &Path, root: &Path) {
    for stamp in stamps {
        let path = stamp.path_from(project);
        let Ok(name) = path.strip_prefix(root) else {
            continue;
        };
        let mut hash = Sha256::new();
        if let Some(prior) = rows.get(name) {
            hash.update(prior);
        }
        stamp.feed_verdict_state(&mut hash);
        rows.insert(name.into(), hash.finalize().into());
    }
}

/// Only wholly untracked directories can contain nested empty directories
/// that neither a Git file row nor the ignored walk records.
fn collapsed(
    files: &Files,
    entries: &Entries,
    until: Instant,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut dirs = BTreeSet::from([PathBuf::new()]);
    // Git can list only nonmatching files in a candidate directory.
    // Collect their parents once, before applying any consumer's file filter.
    for (name, row) in files.table.rows() {
        remaining(until)?;
        if row.is_some_and(|r| r.kind == Kind::Absent) {
            continue;
        }
        for parent in Path::new(name).ancestors().skip(1) {
            if dirs.contains(parent) {
                break;
            }
            dirs.insert(parent.to_owned());
        }
    }
    untracked_folders(
        files,
        entries,
        until,
        |path| !files.exclude.skips(path, true),
        &mut dirs,
    )?;
    Ok(dirs)
}

/// Only Git's collapsed, untracked trees may contain empty directories
/// missing from both lists. Descend only where this consumer needs them.
pub(super) fn untracked_folders(
    files: &Files,
    entries: &Entries,
    until: Instant,
    enter: impl Fn(&Path) -> bool,
    dirs: &mut BTreeSet<PathBuf>,
) -> Result<(), Unkeyable> {
    if files.trees.iter().all(|tree| tree.folders.is_empty()) {
        return Ok(());
    }
    let hidden: BTreeSet<_> = entries
        .iter()
        .filter_map(|(p, folder)| folder.then_some(Path::new(p)))
        .collect();
    let mut todo = Vec::new();
    for tree in &files.trees {
        todo.extend(tree.folders.iter().map(|p| Path::new(&tree.prefix).join(p)));
    }
    while let Some(path) = todo.pop() {
        remaining(until)?;
        if hidden.contains(path.as_path())
            || fastgate_base::forbidden(&path)
            || !enter(&path)
            || files
                .nested
                .contains(path.to_str().ok_or_else(unavailable)?)
        {
            continue;
        }
        let here = files.root.join(&path);
        let meta = std::fs::symlink_metadata(&here).map_err(|_| unavailable())?;
        if !meta.is_dir() || Input::of(&meta) == Input::Redirect {
            return Err(unavailable());
        }
        if crate::outputs::tagged(&here) {
            continue;
        }
        for child in std::fs::read_dir(&here).map_err(|_| unavailable())? {
            remaining(until)?;
            let child = child.map_err(|_| unavailable())?;
            if child.file_type().map_err(|_| unavailable())?.is_dir() && child.file_name() != ".git"
            {
                todo.push(path.join(child.file_name()));
            }
        }
        dirs.insert(path);
    }
    Ok(())
}

fn remaining(until: Instant) -> Result<(), Unkeyable> {
    if Instant::now() >= until {
        return Err(unavailable());
    }
    Ok(())
}

fn unavailable() -> Unkeyable {
    Unkeyable::new("shared preparation could not verify every file and folder revision".into())
}
