//! Arming: one listing per folder, no `stat` per file.

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque, hash_map::Entry},
    ffi::{OsStr, OsString},
    fs, io,
    mem::MaybeUninit,
    path::{Path, PathBuf},
};

use rustix::{
    fd::AsFd,
    fs::inotify::{self, WatchFlags},
    io::Errno,
};

use super::{
    Gap, Marker, Watched, drain,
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

/// What tells that a name came or went. An audit needs this on output parents only.
const NAMES: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVE);

/// Drain the kernel queue every this many visited folders during `walk`, so a tree at the folder
/// bound never overflows `max_queued_events` with our own `read_dir` events.
const DRAIN_EVERY: usize = 128;

/// Breadth first, so the bound leaves out the deepest folders. Each folder is watched before it is
/// listed so no file created during the walk can slip past both the listing and CREATE events.
/// Our own `read_dir` events are drained while ignoring directory reads before the reader starts.
pub(super) fn walk(
    inotify: impl AsFd,
    watched: &Watched<'_>,
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    walk_with(inotify, watched, bound, table, gaps, &mut |_| {});
}

pub(super) fn walk_with(
    inotify: impl AsFd,
    watched: &Watched<'_>,
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
    after_folder: &mut dyn FnMut(&Path),
) {
    let mut queued: HashSet<PathBuf> = HashSet::new();
    let mut queue = VecDeque::new();
    let mut found = |folders: Vec<PathBuf>, queue: &mut VecDeque<PathBuf>| {
        for folder in folders {
            if queued.insert(folder.clone()) {
                queue.push_back(folder);
            }
        }
    };
    found(watched.roots.to_vec(), &mut queue);
    let mut buf = vec![MaybeUninit::<u8>::uninit(); drain::BUFFER];
    let mut since_drain = 0_usize;
    table.ignoring_dir_reads = true;
    while let Some(path) = queue.pop_front() {
        if table.folders.len() == bound {
            gaps.push(Gap::TooMany {
                bound,
                more: queue.len() + 1,
            });
            break;
        }
        let Some(children) = watch_then_list(&inotify, path, watched, table, gaps, after_folder)
        else {
            continue;
        };
        found(children, &mut queue);
        since_drain += 1;
        if since_drain >= DRAIN_EVERY {
            drain::drain_now(&inotify, &mut buf, table);
            since_drain = 0;
        }
    }
    drain::drain_now(&inotify, &mut buf, table);
    table.ignoring_dir_reads = false;
}

/// Watches `path` first, then lists it. A vanished, unreadable, or marked-cache folder has its
/// watch removed again so it leaves no stale descriptor in `table`.
fn watch_then_list(
    inotify: impl AsFd,
    path: PathBuf,
    watched: &Watched<'_>,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
    after_folder: &mut dyn FnMut(&Path),
) -> Option<Vec<PathBuf>> {
    let wd = match inotify::add_watch(inotify.as_fd(), &path, EVENTS | NAMES) {
        Ok(wd) => wd,
        Err(Errno::NOENT | Errno::NOTDIR) => return None,
        Err(error) if fastgate_base::fs::file::shut(&path, &io::Error::from(error)) => {
            return None;
        }
        Err(error) => {
            gaps.push(Gap::Folder {
                folder: path,
                why: watch_error(error),
            });
            return None;
        }
    };
    if table.folders.contains_key(&wd) {
        return None;
    }
    table.folders.insert(
        wd,
        Folder {
            path: path.clone(),
            files: HashMap::new(),
            dirs: HashSet::new(),
            came: Some(BTreeSet::new()),
            listed: false,
            listed_children: BTreeSet::new(),
        },
    );
    let Some((files, mut children)) = list(&path, gaps, None) else {
        remove_watch(&inotify, wd, table);
        return None;
    };
    if marked(&path, &files, watched.cache) {
        remove_watch(&inotify, wd, table);
        return None;
    }
    let dirs: HashSet<OsString> = children
        .iter()
        .filter_map(|sub| sub.file_name().map(OsStr::to_owned))
        .collect();
    children.retain(|sub| !(watched.prune)(sub));
    if let Some(folder) = table.folders.get_mut(&wd) {
        folder.files = files;
        folder.dirs = dirs;
    }
    after_folder(&path);
    Some(children)
}

fn remove_watch(inotify: impl AsFd, wd: i32, table: &mut Table) {
    let _ = inotify::remove_watch(inotify.as_fd(), wd);
    table.folders.remove(&wd);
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
    let dirs: HashSet<OsString> = children
        .iter()
        .filter_map(|sub| sub.file_name().map(OsStr::to_owned))
        .collect();
    children.retain(|sub| !(watched.prune)(sub));
    let came = Some(BTreeSet::new());
    Some((
        Folder {
            path,
            files,
            dirs,
            came,
            listed: false,
            listed_children: BTreeSet::new(),
        },
        children,
    ))
}

fn register(inotify: impl AsFd, folder: Folder, table: &mut Table, gaps: &mut Vec<Gap>) -> bool {
    let events = if table.wide {
        let mut events = EVENTS | WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF;
        if table.cleanup.parent(&folder.path) {
            events |= NAMES;
        }
        events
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
                    dirs: HashSet::new(),
                    came: None,
                    listed: false,
                    listed_children: BTreeSet::new(),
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
