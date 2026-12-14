//! What moved since an earlier look, or since a moment in time.

use super::git::HEAD_LOG;
use super::list::list;
use super::scan::{Table, look, scan};
use super::seen::{Kind, Seen};
use super::stamp::{self, Stamp};
use super::{Files, Stop};
use crate::Unkeyable;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// What a later look found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    /// These paths moved, also when their content is what it was. At least one is named.
    Files(Vec<PathBuf>),
    /// The later look gave no answer, so nothing is known to be unchanged.
    Unknown(String),
}

impl From<Stop> for Changed {
    fn from(stop: Stop) -> Self {
        Self::Unknown(Unkeyable::from(stop).0)
    }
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

impl Changed {
    /// An error when there is a path to name.
    pub(super) fn none_of(paths: Vec<PathBuf>) -> Result<(), Self> {
        match paths.is_empty() {
            true => Ok(()),
            false => Err(Self::Files(paths)),
        }
    }
}

impl Files {
    /// Looks again. Nothing moved since this look began only when the answer is `Ok`: no path came
    /// or went, and every file has the revision it had, so an edit that was undone counts too. A
    /// move of HEAD is named as [`HEAD_LOG`]: files can come with a branch and go with it.
    pub fn again(&self, until: Instant) -> Result<(), Changed> {
        let look = look(&self.root, &self.exclude, until);
        let mut list = list(&self.repo, &look)?;
        let head = list.heads != self.heads;
        let now = scan(look, &mut list, &self.table)?.finish()?;
        let mut moved = moved(&self.table, &now);
        if head {
            moved.push(HEAD_LOG.into());
        }
        Changed::none_of(moved)
    }

    /// The files that changed at or after `when` in this checkout, for a message that says why a
    /// target runs again. A file that was written with the content it had may be named too.
    pub fn changed_since(&self, when: SystemTime) -> Vec<PathBuf> {
        let after = stamp::time(when);
        let known = self.kept.as_ref().filter(|kept| kept.written <= when);
        let mut changed = self.those(|path, seen| {
            let was = known.and_then(|kept| kept.table.at(path));
            seen.newest() >= Some(after) && was.is_none_or(|was| was.digest != seen.digest)
        });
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
fn moved(was: &Table, now: &Table) -> Vec<PathBuf> {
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
