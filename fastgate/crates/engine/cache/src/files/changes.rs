//! What moved since an earlier look, or since a moment in time.

use super::git::HEAD_LOG;
use super::list::list;
use super::scan::{self, Scan, Table, look, scan};
use super::seen::{Kind, Seen};
use super::stamp::{self, Stamp};
use super::{Files, STALE, store};
use crate::Unkeyable;
use crate::declared::Scopes;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

/// What a later look found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    /// These paths moved, also when their content is what it was. At least one is named.
    Files(Vec<PathBuf>),
    /// The later look gave no answer, so nothing is known to be unchanged.
    Unknown(String),
}

impl std::fmt::Display for Changed {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(why) => out.write_str(why),
            Self::Files(paths) => match paths.as_slice() {
                [] => out.write_str("no file changed"),
                [only] => write!(out, "`{}` changed", only.display()),
                [first, more @ ..] => {
                    write!(out, "`{}` and {} more changed", first.display(), more.len())
                }
            },
        }
    }
}

impl Files {
    /// Looks again. Nothing moved since this look began only when the answer is `Ok`: no path came
    /// or went, and every file has the revision it had, so an edit that was undone counts too. A
    /// move of HEAD is named as [`HEAD_LOG`]: files can come with a branch and go with it.
    pub fn again(&self, until: Instant) -> Result<(), Changed> {
        match self.later(until) {
            Ok(None) => Ok(()),
            Ok(Some((_, moved))) if moved.is_empty() => Ok(()),
            Ok(Some((_, moved))) => Err(Changed::Files(moved)),
            Err(why) => Err(Changed::Unknown(why.0)),
        }
    }

    /// Looks again as [`Files::again`] does. When something moved, gives that look, whole and
    /// finished, with the paths that moved: none when only what Git has staged or how it lists a
    /// folder did. This look's rows save reading a file only where its stamps still vouch, as the
    /// index on disk does for [`Files::look`].
    pub(crate) fn later(&self, until: Instant) -> Result<Option<(Files, Vec<PathBuf>)>, Unkeyable> {
        let look = look(&self.root, &self.exclude, until);
        let mut list = list(&self.repo, &look)?;
        let head = list.heads != self.heads;
        let scopes = (self.scopes.clone(), self.owners.get());
        let (scan, owners) = scan(look, &mut list, &self.table, scopes)?;
        let (read, stale) = (scan.read, scan.stale);
        let table = scan.finish()?;
        let mut moved = moved(&self.table, &table);
        if head {
            moved.push(HEAD_LOG.into());
        }
        let same_folders = self
            .trees
            .iter()
            .map(|tree| &tree.folders)
            .eq(list.trees.iter().map(|tree| &tree.folders));
        // What Git has staged moves alone too, and an answer of Git is keyed by it.
        if moved.is_empty() && same_folders && list.index == self.index {
            return Ok(None);
        }
        let mut unwritten = self.unwritten + stale;
        if unwritten > STALE {
            self.write(&Scan {
                paths: Arc::clone(&table.paths),
                rows: table.seen.iter().map(|seen| Ok(*seen)).collect(),
                read: 0,
                stale: 0,
            });
            unwritten = 0;
        }
        fastgate_base::trace::record_files_hashed(read as u64);
        let files = Files {
            repo: self.repo.clone(),
            scopes: self.scopes.clone(),
            root: self.root.clone(),
            folder: self.folder.clone(),
            exclude: self.exclude.clone(),
            heads: list.heads,
            index: list.index,
            trees: list.trees,
            nested: list.nested,
            table,
            owners,
            links: OnceLock::new(),
            whole: OnceLock::new(),
            named: Default::default(),
            widened: Mutex::default(),
            kept: self.kept.clone(),
            hashed: read,
            unwritten,
        };
        Ok(Some((files, moved)))
    }

    /// This look as one with `scopes` takes it: each path that `scopes` needs and this look left
    /// out is looked at now, and every other row is this look's. The rows of `hints`, or else of
    /// the index this look began with, save reading a file whose stamps still vouch. Git is not
    /// asked again, so the list, HEAD and what Git staged are this look's.
    pub(crate) fn widen(
        &self,
        scopes: Option<Arc<Scopes>>,
        hints: Option<&Files>,
        until: Instant,
    ) -> Result<Files, Unkeyable> {
        let empty = Table::default();
        let index = self.kept.as_ref().map(|kept| &kept.table);
        let was = hints.map(|hints| &hints.table).or(index).unwrap_or(&empty);
        let look = look(&self.root, &self.exclude, until);
        let given = scopes
            .as_ref()
            .map(|scopes| self.given(scopes.owned(), until));
        let given = given.transpose()?;
        let needs = |at: usize, path: &str| match (&scopes, &given) {
            (Some(scopes), Some(given)) => {
                given(at) || scopes.needs(Path::new(path), self.tracking(path))
            }
            _ => true,
        };
        let scan = scan::widen(look, &self.table, was, &needs);
        let (read, mut unwritten) = (scan.read, self.unwritten + scan.stale);
        if unwritten > STALE {
            self.write(&scan);
            unwritten = 0;
        }
        fastgate_base::trace::record_files_hashed(read as u64);
        Ok(Files {
            repo: self.repo.clone(),
            scopes,
            root: self.root.clone(),
            folder: self.folder.clone(),
            exclude: self.exclude.clone(),
            heads: self.heads.clone(),
            index: self.index,
            trees: self.trees.clone(),
            nested: self.nested.clone(),
            table: scan.finish()?,
            owners: self.owners.clone(),
            links: OnceLock::new(),
            whole: OnceLock::new(),
            named: Default::default(),
            widened: Mutex::default(),
            kept: self.kept.clone(),
            hashed: self.hashed + read,
            unwritten,
        })
    }

    /// The paths that moved from `earlier`, a look with the same scopes at an earlier moment, to
    /// this one, and [`HEAD_LOG`] when HEAD moved.
    pub(crate) fn moved_since(&self, earlier: &Files) -> Vec<PathBuf> {
        let mut paths = moved(&earlier.table, &self.table);
        if self.heads != earlier.heads {
            paths.push(HEAD_LOG.into());
        }
        paths
    }

    /// Writes what `scan` found as this checkout's index. A path it did not look at keeps the row
    /// of the index this look began with. A lost index costs time and never an answer.
    fn write(&self, scan: &Scan) {
        let index = store::path(&self.folder, &self.root, &self.exclude);
        let kept = self.kept.as_ref().map(|kept| &kept.table);
        let _ = store::write_keeping(&index, &self.root, scan, kept);
    }

    /// The files that changed at or after `when` in this checkout, for a message that says why a
    /// target runs again. A file that was written with the content it had may be named too.
    pub fn changed_since(&self, when: SystemTime) -> Vec<PathBuf> {
        let known = self.kept.as_ref().filter(|kept| kept.written <= when);
        self.since(when, |path, seen| {
            let was = known.and_then(|kept| kept.table.at(path));
            was.is_none_or(|was| was.digest != seen.digest)
        })
    }

    /// The files that were written at or after `when`, with whatever content. The index can be
    /// older than an edit from before `when`, so it cannot say that a file is as it was then.
    pub fn written_since(&self, when: SystemTime) -> Vec<PathBuf> {
        let after = stamp::time(when);
        self.those(|_, seen| seen.newest() >= Some(after))
    }

    /// Whether a file that Git lists, or that the index knew, went away at or after `when`, or a
    /// folder above one was put in its place. A file that came with such a folder keeps its times.
    /// Any other file that came says so by its own times, as [`Self::written_since`] tells.
    pub fn moved_away_since(&self, when: SystemTime) -> bool {
        let after = stamp::time(when);
        let known = self.kept.iter().flat_map(|kept| kept.table.paths.iter());
        let unlisted = known.filter(|name| self.table.position(name).is_none());
        let unlisted = unlisted.map(|name| (name.as_str(), None));
        let names: Vec<_> = self.table.rows().chain(unlisted).collect();
        let mut folders = BTreeSet::new();
        for (name, _) in &names {
            let mut above = Path::new(name).ancestors().skip(1);
            while above.next().is_some_and(|folder| folders.insert(folder)) {}
        }
        // Each one stands behind the folder that holds it.
        let mut moved = BTreeSet::new();
        for folder in folders {
            let now = Stamp::at(&self.root.join(folder)).ok().flatten();
            let changed = match now {
                // Its names are as they were, and the folder itself is not.
                Some((_, now)) if now.written < after && now.changed >= after => return true,
                Some((_, now)) => now.written >= after,
                None => folder.parent().is_none_or(|above| moved.contains(above)),
            };
            if changed {
                moved.insert(folder);
            }
        }
        let lost = |name: &str, seen: Option<Seen>| match seen {
            Some(seen) => seen.kind == Kind::Absent,
            // A scoped look leaves out what no target needs, so only the disk can say of such a
            // file. A folder in its place is not the file.
            None => {
                let now = self.root.join(name).symlink_metadata();
                now.map_or(true, |now| now.is_dir())
            }
        };
        names.iter().any(|(name, seen)| {
            let folder = Path::new(name).parent();
            folder.is_some_and(|folder| moved.contains(folder)) && lost(name, *seen)
        })
    }

    /// Whether a folder of the checkout gained or lost a name at or after `when`, so that this look
    /// may miss a file or a folder, an ignored one too. No file is looked at. Nobody can say it of a
    /// folder that Git names whole, because empty folders below it are in no list.
    pub fn names_moved_since(&self, when: SystemTime) -> bool {
        if self.trees.iter().any(|tree| !tree.folders.is_empty()) {
            return true;
        }
        let after = stamp::time(when);
        let mut folders = BTreeSet::from([Path::new("")]);
        for (name, _) in self.table.rows() {
            let mut above = Path::new(name).ancestors().skip(1);
            while above.next().is_some_and(|folder| folders.insert(folder)) {}
        }
        folders.into_iter().any(|folder| {
            let now = Stamp::at(&self.root.join(folder)).ok().flatten();
            now.is_none_or(|(_, now)| now.newest() >= after)
        })
    }

    fn since(&self, when: SystemTime, counts: impl Fn(&str, &Seen) -> bool) -> Vec<PathBuf> {
        let after = stamp::time(when);
        let mut changed =
            self.those(|path, seen| seen.newest() >= Some(after) && counts(path, seen));
        let there = |path: &str| {
            let at = self.table.position(path);
            at.is_some_and(|at| self.table.seen[at].is_none_or(|seen| seen.kind != Kind::Absent))
        };
        // A folder's times say when it lost a name.
        let lost = |path: &str| {
            let full = self.root.join(path);
            let folder = full.parent().map(Stamp::at);
            let folder = folder.and_then(Result::ok).flatten();
            folder.is_none_or(|(_, stamp)| stamp.newest() >= after)
        };
        let gone = self.kept.iter().flat_map(|kept| kept.table.paths.iter());
        let gone = gone.filter(|path| !there(path) && lost(path));
        changed.extend(gone.map(PathBuf::from));
        changed.sort_unstable();
        changed
    }

    /// The files that a tool which compares only size and whole seconds can take for the ones it
    /// read during `ran`, the time from its start to its end. A file is named when it changed
    /// after the start, and its write time does not say so.
    pub fn changed_with_old_time(&self, ran: &Range<SystemTime>) -> Vec<PathBuf> {
        let start = stamp::quiet_before(ran.start);
        let (end, _) = stamp::time(ran.end);
        self.those(|path, seen| {
            let was = self.kept.as_ref().and_then(|kept| kept.table.at(path));
            // Windows has no change time, so there only the index knows what the file was.
            let was = was.filter(|was| was.digest != seen.digest);
            let pairs = [
                (seen.stamp, was.and_then(|was| was.stamp)),
                (seen.behind, was.and_then(|was| was.behind)),
            ];
            pairs.into_iter().any(|(now, was)| {
                now.is_some_and(|now| {
                    let alike = |was: Stamp| (was.size, was.written.0) == (now.size, now.written.0);
                    now.newest() >= start && now.written.0 <= end || was.is_some_and(alike)
                })
            })
        })
    }

    pub(super) fn those(&self, wanted: impl Fn(&str, &Seen) -> bool) -> Vec<PathBuf> {
        let rows = self.table.rows();
        rows.filter(|(path, seen)| seen.is_some_and(|seen| wanted(path, &seen)))
            .map(|(path, _)| PathBuf::from(path))
            .collect()
    }
}

/// The paths that only one of two looks lists, or that have another revision in the second one.
pub(super) fn moved(was: &Table, now: &Table) -> Vec<PathBuf> {
    let gone = was.rows().filter(|(path, _)| now.position(path).is_none());
    let refused = |path: &str| was.refused.get(path) == now.refused.get(path);
    let moved = now.rows().enumerate().filter(|&(at, (path, seen))| {
        let was = was.near(at, path).map(|at| was.seen[at]);
        let same = match (was, seen) {
            (Some(Some(was)), Some(seen)) => was.same(&seen),
            (Some(None), None) => refused(path),
            _ => false,
        };
        !same
    });
    let moved = moved.map(|(_, row)| row);
    let paths: BTreeSet<&Path> = gone.chain(moved).map(|(path, _)| path.as_ref()).collect();
    paths.into_iter().map(Into::into).collect()
}
