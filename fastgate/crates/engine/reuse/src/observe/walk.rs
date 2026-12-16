//! Arming: one listing and one watch per folder, no `stat` per file.

use std::{
    collections::{HashMap, HashSet, VecDeque},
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
    Gap, Marker, Watched,
    table::{Folder, Seen, Table},
};

/// Opens and read signs only: a write tells nothing a later `stat` does not. `ONLYDIR` and
/// `DONT_FOLLOW` make a folder that turned into a link since its listing a failed watch, never
/// a watch on whatever the link names.
const EVENTS: WatchFlags = WatchFlags::OPEN
    .union(WatchFlags::ACCESS)
    .union(WatchFlags::CLOSE_NOWRITE)
    .union(WatchFlags::ONLYDIR)
    .union(WatchFlags::DONT_FOLLOW);

/// Breadth first, so the bound leaves out the deepest folders. Each folder is listed once even
/// when roots overlap. A folder reached by a second path that the kernel already watches keeps
/// its first path. A folder marked as a cache is neither watched nor entered.
pub(super) fn walk(
    inotify: impl AsFd,
    watched: &Watched<'_>,
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    let mut queued: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<PathBuf> = watched
        .roots
        .iter()
        .filter(|root| queued.insert((*root).clone()))
        .cloned()
        .collect();
    while let Some(path) = queue.pop_front() {
        if table.folders.len() == bound {
            gaps.push(Gap::TooMany {
                bound,
                more: queue.len() + 1,
            });
            return;
        }
        let Some((files, folders)) = list(&path, gaps) else {
            continue;
        };
        if marked(&path, &files, watched.cache) {
            continue;
        }
        let entered = folders.into_iter().filter(|sub| !(watched.prune)(sub));
        queue.extend(entered.filter(|sub| queued.insert(sub.clone())));
        match inotify::add_watch(inotify.as_fd(), &path, EVENTS) {
            Ok(wd) => {
                table.folders.entry(wd).or_insert(Folder { path, files });
            }
            Err(error) => gaps.push(Gap::Folder {
                folder: path,
                why: watch_error(error),
            }),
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

/// The regular files of one folder by name, and its real subfolders. A folder that is gone or is
/// not a folder holds nothing to watch, so it is skipped without a gap.
fn list(path: &Path, gaps: &mut Vec<Gap>) -> Option<(HashMap<OsString, Seen>, Vec<PathBuf>)> {
    let cannot = |error: io::Error, gaps: &mut Vec<Gap>| {
        let quiet = matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        );
        if !quiet {
            gaps.push(Gap::Folder {
                folder: path.to_path_buf(),
                why: error.to_string(),
            });
        }
    };
    let entries = fs::read_dir(path)
        .map_err(|error| cannot(error, gaps))
        .ok()?;
    let (mut files, mut folders) = (HashMap::new(), Vec::new());
    for entry in entries {
        let entry = entry.map_err(|error| cannot(error, gaps)).ok()?;
        // The type comes from the listing itself; only a file system that leaves it out costs a
        // `stat`, and an entry that vanished meanwhile has nothing to watch.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() {
            files.insert(entry.file_name(), Seen::default());
        } else if kind.is_dir() {
            folders.push(entry.path());
        }
    }
    Some((files, folders))
}

fn watch_error(error: Errno) -> String {
    if error == Errno::NOSPC {
        return "the account's inotify watch limit is reached (fs.inotify.max_user_watches)"
            .to_owned();
    }
    io::Error::from(error).to_string()
}
