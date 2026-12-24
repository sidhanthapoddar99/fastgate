//! Arming: one listing per folder, no `stat` per file.

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque, hash_map::Entry},
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
};

use rustix::{
    fd::AsFd,
    fs::inotify::{self, WatchFlags},
    io::Errno,
};

use super::{
    Gap, Marker, Together, Watched,
    table::{Folder, Seen, Table},
};

#[cfg(test)]
mod tests;
pub(super) mod wide;

/// Opens and read signs only: a write tells nothing a later `stat` does not. `ONLYDIR` and
/// `DONT_FOLLOW` make a folder that turned into a link since its listing a failed watch, never
/// a watch on whatever the link names.
const EVENTS: WatchFlags = WatchFlags::OPEN
    .union(WatchFlags::ACCESS)
    .union(WatchFlags::CLOSE_NOWRITE)
    .union(WatchFlags::ONLYDIR)
    .union(WatchFlags::DONT_FOLLOW);

/// What tells that a name came or went. A walk of a whole checkout has no use for it.
const NAMES: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVE);

/// Breadth first, so the bound leaves out the deepest folders. Each folder is listed once even
/// when roots overlap. A folder reached by a second path that the kernel already watches keeps
/// its first path. A folder marked as a cache is neither watched nor entered. The folders of
/// `together` come last, all of them or none.
pub(super) fn walk(
    inotify: impl AsFd,
    watched: &Watched<'_>,
    (bound, together): (usize, Option<Together<'_>>),
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    let mut queued: HashSet<PathBuf> = HashSet::new();
    let (mut queue, mut last) = (VecDeque::new(), VecDeque::new());
    let mut found = |folders: Vec<PathBuf>, queue: &mut VecDeque<PathBuf>| {
        for folder in folders {
            if queued.insert(folder.clone()) {
                let apart = together.is_some_and(|together| (together.holds)(&folder));
                (if apart { &mut last } else { &mut *queue }).push_back(folder);
            }
        }
    };
    found(watched.roots.to_vec(), &mut queue);
    while let Some(path) = queue.pop_front() {
        if table.folders.len() == bound {
            gaps.push(Gap::TooMany {
                bound,
                more: queue.len() + 1,
            });
            return;
        }
        let Some((folder, folders)) = visit(path, watched, gaps, None) else {
            continue;
        };
        found(folders, &mut queue);
        register(&inotify, folder, table, gaps);
    }
    let Some(Together { prune, bound, .. }) = together else {
        return;
    };
    let watched = &Watched { prune, ..*watched };
    let mut folders = Vec::new();
    while let Some(path) = last.pop_front() {
        if folders.len() == bound {
            let more = folders.len() + last.len() + 1;
            gaps.push(Gap::TooMany { bound, more });
            return;
        }
        if let Some((folder, below)) = visit(path, watched, gaps, None) {
            last.extend(below);
            folders.push(folder);
        }
    }
    for folder in folders {
        register(&inotify, folder, table, gaps);
    }
}

fn visit(
    path: PathBuf,
    watched: &Watched<'_>,
    gaps: &mut Vec<Gap>,
    discovery: Option<&mut wide::Discovery>,
) -> Option<(Folder, Vec<PathBuf>)> {
    let ordinary = discovery.is_none();
    let (files, mut children) = list(&path, gaps, discovery)?;
    if ordinary && marked(&path, &files, watched.cache) {
        return None;
    }
    children.retain(|sub| !(watched.prune)(sub));
    let came = Some(BTreeSet::new());
    Some((Folder { path, files, came }, children))
}

fn register(inotify: impl AsFd, folder: Folder, table: &mut Table, gaps: &mut Vec<Gap>) -> bool {
    let events = if table.wide {
        EVENTS | WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF
    } else {
        EVENTS | NAMES
    };
    match inotify::add_watch(inotify.as_fd(), &folder.path, events) {
        Ok(wd) => {
            let Entry::Vacant(entry) = table.folders.entry(wd) else {
                if table.wide {
                    gaps.push(Gap::Folder {
                        folder: folder.path,
                        why: "another path shares this watch, so reads are ambiguous".into(),
                    });
                }
                return false;
            };
            entry.insert(folder);
            true
        }
        Err(error) => {
            gaps.push(Gap::Folder {
                folder: folder.path,
                why: watch_error(error),
            });
            false
        }
    }
}

/// Single files: one watch on each one's folder, which keeps that name only and is neither listed
/// nor entered. A folder a root already listed keeps its listing. One `symlink_metadata` per file
/// says whether it is a regular file at arming; anything else, a missing file included, is
/// skipped without a gap, as a listing would skip it.
pub(super) fn files(
    inotify: impl AsFd,
    files: &[PathBuf],
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    let mut more = 0;
    for path in files {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file()) {
            continue;
        }
        let known = |table: &Table| table.folders.values().any(|seen| seen.path == folder);
        if table.folders.len() >= bound && !known(table) {
            more += 1;
            continue;
        }
        match inotify::add_watch(inotify.as_fd(), folder, EVENTS) {
            Ok(wd) => {
                let seen = table.folders.entry(wd).or_insert_with(|| Folder {
                    path: folder.to_path_buf(),
                    files: HashMap::new(),
                    came: None,
                });
                seen.files.entry(name.to_owned()).or_default();
            }
            Err(error) => gaps.push(Gap::Folder {
                folder: folder.to_path_buf(),
                why: watch_error(error),
            }),
        }
    }
    if more == 0 {
        return;
    }
    let reached = gaps.iter_mut().find_map(|gap| match gap {
        Gap::TooMany { more, .. } => Some(more),
        _ => None,
    });
    match reached {
        Some(reached) => *reached += more,
        None => gaps.push(Gap::TooMany { bound, more }),
    }
}

/// Whether the listing `files` of `folder` shows the cache's marker and the caller says the folder
/// is a cache.
fn marked(folder: &Path, files: &HashMap<OsString, Seen>, cache: Option<Marker<'_>>) -> bool {
    cache.is_some_and(|cache| files.contains_key(OsStr::new(cache.name)) && (cache.marks)(folder))
}

/// A wide audit needs evidence for every directory it discovered, even one that disappeared.
fn list(
    path: &Path,
    gaps: &mut Vec<Gap>,
    mut discovery: Option<&mut wide::Discovery>,
) -> Option<(HashMap<OsString, Seen>, Vec<PathBuf>)> {
    let wide = discovery.is_some();
    let cannot = |error: io::Error, gaps: &mut Vec<Gap>| {
        let quiet = matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        );
        if wide || !quiet {
            gaps.push(Gap::Folder {
                folder: path.to_path_buf(),
                why: error.to_string(),
            });
        }
    };
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        // Nothing that the run starts can read or write in it.
        Err(error) if fastgate_base::fs::file::shut(path, &error) => return None,
        Err(error) => {
            cannot(error, gaps);
            return None;
        }
    };
    let (mut files, mut folders) = (HashMap::new(), Vec::new());
    for entry in entries {
        let entry = entry.map_err(|error| cannot(error, gaps)).ok()?;
        // The type comes from the listing itself; only a file system that leaves it out costs a
        // `stat`, and an entry that vanished meanwhile has nothing to watch.
        let Some(kind) = entry_type(entry.file_type(), path, wide, gaps) else {
            continue;
        };
        if kind.is_file() {
            files.insert(entry.file_name(), Seen::default());
        } else if kind.is_dir() && discovery.as_mut().is_none_or(|room| room.reserve()) {
            folders.push(entry.path());
        }
    }
    Some((files, folders))
}

fn entry_type(
    result: io::Result<fs::FileType>,
    path: &Path,
    wide: bool,
    gaps: &mut Vec<Gap>,
) -> Option<fs::FileType> {
    match result {
        Ok(kind) => Some(kind),
        Err(error) => {
            if wide {
                gaps.push(Gap::Folder {
                    folder: path.to_owned(),
                    why: format!("could not identify a directory entry ({error})"),
                });
            }
            None
        }
    }
}

fn watch_error(error: Errno) -> String {
    if error == Errno::NOSPC {
        return "the account's inotify watch limit is reached (fs.inotify.max_user_watches)"
            .to_owned();
    }
    io::Error::from(error).to_string()
}
