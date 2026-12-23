//! What one pass counts in its checkout that Git does not list, kept as the pass's own look found
//! it. A later look tells from it whether each file is still what the pass counted.

use super::output::{Read, one};
use super::packages::{self, Packages};
use super::python;
use super::walk::Chain;
use super::{Digests, Ignored};
use crate::files::scan::look;
use crate::files::seen::{Look, Seen};
use crate::files::stamp::{Stamp, sealed};
use fastgate_base::hex;
use fastgate_workspace::config::FastIgnore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

/// The files, by path from the checkout's top, with forward slashes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counted {
    /// Each file and folder that the key counts, and each file the pass checks beside its key.
    files: BTreeMap<String, Row>,
    /// What an installer wrote down about its packages, as far as the key reads it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    installed: BTreeMap<String, Row>,
    /// The folders above all of these that are links.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    through: BTreeSet<String>,
    /// Those of `files` that a test opened and the key leaves out. A later fresh run looks at each
    /// before and after, as at an input.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub opened: BTreeSet<String>,
    /// Folders in the checkout behind a link, whose listed files the pass counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub destinations: Vec<String>,
    /// Whether the pass counts every file that Git lists in the target's reach, docs included,
    /// because its language cannot name which of them the target reads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reach: bool,
}

/// What stood for one path: the digest of its content as the key has it, then the digest of its
/// revision, both in hex. A path that counts by being there has no revision, and one where the pass
/// counts that nothing is there has neither.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct Row(String);

impl Row {
    fn new(content: &[u8; 32], revision: Option<&[u8; 32]>) -> Self {
        let mut row = hex::encode(content);
        hex::push(&mut row, revision.map_or(&[][..], |digest| digest));
        Self(row)
    }

    fn content(&self) -> &str {
        self.0.get(..64).unwrap_or_default()
    }

    fn revision(&self) -> &str {
        self.0.get(64..).unwrap_or_default()
    }
}

/// How a recorded path is now.
enum Now {
    Same,
    /// It holds what it held, at another revision.
    Again(Row),
    /// It holds something else, or nobody can tell.
    Changed,
    /// Nothing is there.
    Gone,
}

/// The longest one look at the recorded files may read. A file it does not reach counts as changed.
const LIMIT: Duration = Duration::from_secs(60);

/// One look at recorded files.
pub struct Recheck {
    look: Look,
    /// Whether to read a file that was written since. Unread, it counts as changed.
    reads: bool,
}

impl Recheck {
    /// Below `top`, the checkout's top. `rules` are those of its `.fastignore`.
    pub fn new(top: &Path, rules: &FastIgnore, reads: bool) -> Self {
        let look = look(top, rules, Instant::now() + LIMIT);
        Self { look, reads }
    }

    /// The rows that the key can hold for the file at `path`, of which `seen` says what is there:
    /// its own, and for a link that leads through others, the one that their texts join.
    fn rows(&self, path: &str, seen: &Seen) -> impl Iterator<Item = Row> {
        let mut read = Read::default();
        read.add(path, seen);
        let own = row(&read, path);
        let chained = std::iter::once_with(move || {
            let hops = Chain::of(&self.look.root, path)?;
            hops.bind(path, &mut read).ok()?;
            row(&read, path)
        });
        own.into_iter().chain(chained.flatten())
    }

    /// The path as it is now, told by its revision, which `stamp` gives, and by its content only
    /// when that moved.
    fn file(&self, path: &str, was: &Row, (meta, stamp): (Metadata, Stamp)) -> Option<Row> {
        let behind = || Stamp::behind(&self.look.root.join(path)).ok()?;
        let behind = meta.is_symlink().then(behind);
        let behind = behind.flatten().filter(|(meta, _)| meta.is_file());
        let unread = Seen {
            stamp: Some(stamp),
            behind: behind.map(|(_, stamp)| stamp),
            ..Seen::ABSENT
        };
        let same = |row: &Row| row.revision() == was.revision();
        if self.rows(path, &unread).any(|row| same(&row)) {
            return Some(was.clone());
        }
        // A new hard link moves the change time alone, and must not pass for an edit.
        let last = unread.behind.as_ref().or(unread.stamp.as_ref())?;
        if !self.reads && last.written == last.changed {
            return None;
        }
        // A large file counts by its size and time, so its bytes are read last.
        [false, true].into_iter().find_map(|read| {
            let seen = one(&self.look, path, read, None, false).ok()?;
            let mut rows = self.rows(path, &seen);
            rows.find(|row| row.content() == was.content())
        })
    }

    /// As [`Self::file`], for what an installer wrote down. Some of it counts by a part of its text
    /// alone, which a new revision never shows to be the same.
    fn mark(&self, path: &str, was: &Row) -> Option<Row> {
        if hex::encode(packages::revision(&self.behind(path)?)) == was.revision() {
            return Some(was.clone());
        }
        if !self.reads && !path.ends_with('/') {
            return None;
        }
        let now = self.installed(path)?;
        (now.content() == was.content()).then_some(now)
    }

    fn behind(&self, path: &str) -> Option<Stamp> {
        let found = Stamp::behind(&self.look.root.join(path)).ok()?;
        found.map(|(_, stamp)| stamp)
    }

    /// The row of a file that an installer wrote, by its bytes, or of a folder of packages, by the
    /// names in it. What tools hide there for themselves is no package.
    fn installed(&self, path: &str) -> Option<Row> {
        if !path.ends_with('/') {
            let mut found = Packages::default();
            found.bytes(&self.look, path.to_owned()).ok()?;
            let content = found.content.get(path)?;
            return Some(Row::new(content, found.revisions.get(path)));
        }
        let stamp = self.behind(path)?;
        let names = packages::names(&self.look, path).ok()?;
        let names = names.iter().map(|entry| entry.name.as_bytes());
        let shown = names.filter(|name| !name.starts_with(b".") && name != b"__pycache__");
        let names: Vec<&[u8]> = shown.collect();
        Some(Row::new(&sealed(&names), Some(&packages::revision(&stamp))))
    }

    fn now(&self, path: &str, was: &Row, installed: bool, through: &BTreeSet<String>) -> Now {
        // A link that took the place of a folder leads to files the pass did not count.
        if above(path).any(|above| !through.contains(above) && self.link(above)) {
            return Now::Changed;
        }
        let there = match Stamp::at(&self.look.root.join(path)) {
            Ok(Some(there)) if !was.0.is_empty() => there,
            Ok(None) if was.0.is_empty() => return Now::Same,
            Ok(None) => return Now::Gone,
            Ok(Some(_)) | Err(_) => return Now::Changed,
        };
        let found = match installed {
            _ if was.revision().is_empty() => return Now::Same,
            true => self.mark(path, was),
            false => self.file(path, was, there),
        };
        match found {
            Some(row) if row == *was => Now::Same,
            Some(row) => Now::Again(row),
            None => Now::Changed,
        }
    }

    fn link(&self, folder: &str) -> bool {
        let meta = self.look.root.join(folder).symlink_metadata();
        meta.is_ok_and(|meta| meta.is_symlink())
    }
}

/// The folders above `path`, the nearest first.
fn above(path: &str) -> impl Iterator<Item = &str> {
    let path = path.trim_end_matches('/');
    path.rmatch_indices('/').map(|(at, _)| &path[..at])
}

fn row(read: &Read, path: &str) -> Option<Row> {
    Some(Row::new(read.files.get(path)?, read.revisions.get(path)))
}

impl Counted {
    /// Whether the pass counts the file at `path`.
    pub fn holds(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    /// The first path that is not as the pass counted it, or `Some(None)` for one that is gone,
    /// which has no name to show. With it, this record at the revisions of now, when a file on the
    /// way there holds what it held at another one: kept, it spares the next look reading them.
    pub fn moved(&self, look: &Recheck) -> (Option<Option<&str>>, Option<Self>) {
        let mut fresh = None;
        let files = self.files.iter().map(|row| (row, false));
        let marks = self.installed.iter().map(|row| (row, true));
        for ((path, was), installed) in files.chain(marks) {
            match look.now(path, was, installed, &self.through) {
                Now::Same => {}
                Now::Again(row) => {
                    let fresh = fresh.get_or_insert_with(|| self.clone());
                    let rows = match installed {
                        true => &mut fresh.installed,
                        false => &mut fresh.files,
                    };
                    rows.insert(path.clone(), row);
                }
                Now::Changed => return (Some(Some(path)), fresh),
                Now::Gone => return (Some(None), fresh),
            }
        }
        (None, fresh)
    }

    /// Adds the file at `path` as it is now, for a pass that checks it beside its key. Not when it
    /// changed at or after `since`, because the pass may have counted what was there before.
    #[must_use]
    pub fn add(&mut self, look: &Recheck, path: String, since: (i64, i64)) -> bool {
        let Ok(seen) = one(&look.look, &path, true, None, false) else {
            return false;
        };
        if seen.newest().is_some_and(|newest| newest >= since) {
            return false;
        }
        let row = look.rows(&path, &seen).next().unwrap_or_default();
        self.files.insert(path, row);
        true
    }

    /// This record of a pass of one part, with what `whole` says of the rest of its target.
    pub fn beside(mut self, whole: Self) -> Self {
        let join = |mut rest: BTreeMap<_, _>, own| {
            rest.extend::<BTreeMap<_, _>>(own);
            rest
        };
        self.files = join(whole.files, self.files);
        self.installed = join(whole.installed, self.installed);
        self.through.extend(whole.through);
        self.opened.extend(whole.opened);
        self.destinations.extend(whole.destinations);
        self.destinations.sort_unstable();
        self.destinations.dedup();
        self.reach |= whole.reach;
        self
    }

    /// This list with what only the disk says now: the names in each folder of packages, and which
    /// folders above the recorded paths are links. `None` when a package came or went at or after
    /// `since`, the time before the look that the pass counts by.
    pub fn trace(mut self, look: &Recheck, since: (i64, i64)) -> Option<Self> {
        // An environment that holds no package yet has no row that says so.
        let homes = self.installed.keys();
        let homes = homes.filter_map(|path| path.strip_suffix(python::CONFIG)?.strip_suffix('/'));
        let sites = homes.map(|home| python::environment_sites(&look.look, home));
        for site in sites.collect::<Result<Vec<_>, _>>().ok()?.concat() {
            let site = site + "/";
            if look.behind(&site).is_some() {
                self.installed.entry(site).or_default();
            }
        }
        for (path, row) in &mut self.installed {
            if path.ends_with('/') && row.0.is_empty() {
                let still = look.behind(path)?.newest() < since;
                *row = look.installed(path).filter(|_| still)?;
            }
        }
        let paths = self.files.keys().chain(self.installed.keys());
        let folders: BTreeSet<&str> = paths.flat_map(|path| above(path)).collect();
        let links = folders.into_iter().filter(|folder| look.link(folder));
        self.through = links.map(str::to_owned).collect();
        Some(self)
    }

    /// The first change of `changed`, relative to the checkout's top, that lies in a folder the
    /// pass counts through a link.
    pub fn behind_link<'a>(&self, changed: &'a [String]) -> Option<&'a str> {
        let under = |path: &&String| {
            let path = Path::new(path.as_str());
            self.destinations
                .iter()
                .any(|folder| path.starts_with(folder))
        };
        changed.iter().find(under).map(String::as_str)
    }
}

impl Ignored {
    /// The key's own list, less what Git `lists`. What an installer left above the checkout is not
    /// in it.
    pub(crate) fn record(&self, lists: impl Fn(&Path) -> bool) -> Counted {
        let own = |path: &str| {
            let path = Path::new(path);
            let mut parts = path.components();
            parts.all(|part| matches!(part, Component::Normal(_))) && !lists(path)
        };
        let rows = |digests: &Digests| -> BTreeMap<String, Row> {
            let own = digests.iter().filter(|(path, _)| own(path));
            own.map(|(path, content)| (path.clone(), Row::new(content, self.revisions.get(path))))
                .collect()
        };
        let files = rows(&self.files);
        let mut installed = rows(&self.installed);
        installed.retain(|path, _| !files.contains_key(path));
        // A package that is new shows only in the folder that holds it, which has no row in the
        // key. The folder of a file that an installer wrote is the package itself.
        let homes = installed.iter().flat_map(|(path, row)| {
            let homes = above(path).skip(usize::from(!row.revision().is_empty()));
            homes.filter(|home| {
                let mut packages = self.packages.iter();
                packages.any(|folder| Path::new(home).starts_with(folder))
            })
        });
        let homes: BTreeSet<String> = homes.map(|home| format!("{home}/")).collect();
        installed.extend(homes.into_iter().map(|home| (home, Row::default())));
        Counted {
            files,
            installed,
            ..Counted::default()
        }
    }
}
