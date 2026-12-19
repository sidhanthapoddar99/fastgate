//! Arming: one listing per folder, no `stat` per file.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque, hash_map::Entry},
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
    Folders, Gap, Marker, Observed, Watched,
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
        let Some((folder, folders)) = visit(path, watched, gaps) else {
            continue;
        };
        queue.extend(folders.into_iter().filter(|sub| queued.insert(sub.clone())));
        register(&inotify, folder, table, gaps);
    }
}

/// Reading the children of a watched parent queues directory events. Finish the whole walk
/// first. Only folders with names the event table can match need a watch. Keep counting past
/// the bound without retaining any more listings.
pub(super) fn wide(
    inotify: impl AsFd,
    watched: &Watched<'_>,
    bound: usize,
    table: &mut Table,
    observed: &mut Observed,
) {
    let [root] = watched.roots else {
        observed.gaps.push(Gap::Unavailable(
            "a read audit needs one checkout root".into(),
        ));
        return;
    };
    let mut queue = VecDeque::from([root.clone()]);
    let mut pending = Vec::new();
    let mut more = 0;
    while let Some(path) = queue.pop_front() {
        let Some((folder, children)) = visit(path, watched, &mut observed.gaps) else {
            continue;
        };
        queue.extend(children);
        let counts = counts(root, &folder.path, &mut observed.roots);
        counts.listed += 1;
        if !folder.files.is_empty() {
            counts.eligible += 1;
            if pending.len() < bound {
                pending.push(folder);
            } else {
                more += 1;
            }
        }
    }
    if more > 0 {
        observed.gaps.push(Gap::TooMany { bound, more });
    }
    for folder in pending {
        let counts = counts(root, &folder.path, &mut observed.roots);
        if register(&inotify, folder, table, &mut observed.gaps) {
            counts.watched += 1;
        }
    }
}

fn counts<'a>(
    root: &Path,
    path: &Path,
    roots: &'a mut BTreeMap<PathBuf, Folders>,
) -> &'a mut Folders {
    let relative = path
        .strip_prefix(root)
        .expect("the walk stays under its root");
    let top = Path::new(relative.iter().next().unwrap_or_default());
    if !roots.contains_key(top) {
        roots.insert(top.to_owned(), Folders::default());
    }
    roots.get_mut(top).expect("the root was just counted")
}

fn visit(
    path: PathBuf,
    watched: &Watched<'_>,
    gaps: &mut Vec<Gap>,
) -> Option<(Folder, Vec<PathBuf>)> {
    let (files, mut children) = list(&path, gaps)?;
    if marked(&path, &files, watched.cache) {
        return None;
    }
    children.retain(|sub| !(watched.prune)(sub));
    Some((Folder { path, files }, children))
}

fn register(inotify: impl AsFd, folder: Folder, table: &mut Table, gaps: &mut Vec<Gap>) -> bool {
    match inotify::add_watch(inotify.as_fd(), &folder.path, EVENTS) {
        Ok(wd) => {
            let Entry::Vacant(entry) = table.folders.entry(wd) else {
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
