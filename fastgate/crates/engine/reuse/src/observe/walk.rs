//! Arming: one listing per folder, no `stat` per file.

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque, hash_map::Entry},
    ffi::{OsStr, OsString},
    fs, io,
    mem::MaybeUninit,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use rustix::{
    fd::{AsFd, OwnedFd},
    fs::inotify::{self, WatchFlags},
    io::Errno,
};

use super::{
    Gap, Marker, Watched, drain,
    listing::{EntryKind, Listing},
    table::{Folder, Seen, Table, WatchKey},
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
    queues: &[OwnedFd],
    watched: &Watched<'_>,
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    walk_with(queues, watched, bound, table, gaps, &mut |_| {});
}

pub(super) fn walk_with(
    queues: &[OwnedFd],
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
    let mut next_queue = 0_usize;
    table.ignoring_dir_reads = true;
    while let Some(path) = queue.pop_front() {
        if table.folders.len() == bound {
            gaps.push(Gap::TooMany {
                bound,
                more: queue.len() + 1,
            });
            break;
        }
        let q = next_queue % queues.len();
        next_queue = next_queue.wrapping_add(1);
        let Some(children) = watch_then_list(
            (&queues[q], q as u8),
            path,
            watched,
            table,
            gaps,
            after_folder,
        ) else {
            continue;
        };
        found(children, &mut queue);
        since_drain += 1;
        if since_drain >= DRAIN_EVERY {
            drain::drain_all(queues, &mut buf, table);
            since_drain = 0;
        }
    }
    drain::drain_all(queues, &mut buf, table);
    table.ignoring_dir_reads = false;
}

/// Watches `path` first, then checks the handed listing against its change time or lists it.
/// A vanished, unreadable, or marked-cache folder has its watch removed again so it leaves no
/// stale descriptor in `table`.
fn watch_then_list(
    (inotify, queue): (impl AsFd, u8),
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
            gaps.push(watch_error(path, error));
            return None;
        }
    };
    let key = WatchKey { queue, wd };
    if table.folders.contains_key(&key) {
        return None;
    }
    table.folders.insert(
        key,
        Folder {
            path: path.clone(),
            files: HashMap::new(),
            dirs: HashSet::new(),
            came: Some(BTreeSet::new()),
            listed: false,
            listed_children: BTreeSet::new(),
        },
    );
    let entries = cached_entries(&path, watched.listing).or_else(|| list(&path, gaps, None));
    let Some((files, mut children)) = entries else {
        remove_watch(&inotify, key, table);
        return None;
    };
    if marked(&path, &files, watched.cache) {
        remove_watch(&inotify, key, table);
        return None;
    }
    let dirs: HashSet<OsString> = children
        .iter()
        .filter_map(|sub| sub.file_name().map(OsStr::to_owned))
        .collect();
    children.retain(|sub| !(watched.prune)(sub));
    if let Some(folder) = table.folders.get_mut(&key) {
        folder.files = files;
        folder.dirs = dirs;
    }
    after_folder(&path);
    Some(children)
}

/// Uses the coordinator's listing for `path` only if its change time now (after `add_watch`)
/// equals the listing's and lies before the moment the listing began.
fn cached_entries(
    path: &Path,
    listing: Option<&Listing>,
) -> Option<(HashMap<OsString, Seen>, Vec<PathBuf>)> {
    let listing = listing?;
    let cached = listing.get(path)?;
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() {
        return None;
    }
    let now = (meta.ctime(), meta.ctime_nsec());
    if now != cached.changed || now >= listing.before() {
        return None;
    }
    let mut files = HashMap::new();
    let mut children = Vec::new();
    for (name, kind) in &cached.entries {
        match kind {
            EntryKind::File => {
                files.insert(name.clone(), Seen::default());
            }
            EntryKind::Dir => children.push(path.join(name)),
            EntryKind::Other => {}
        }
    }
    Some((files, children))
}

fn remove_watch(inotify: impl AsFd, key: WatchKey, table: &mut Table) {
    let _ = inotify::remove_watch(inotify.as_fd(), key.wd);
    table.folders.remove(&key);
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
            let Entry::Vacant(entry) = table.folders.entry(WatchKey { queue: 0, wd }) else {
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
            gaps.push(watch_error(folder.path, error));
            false
        }
    }
}

/// Single files: one watch on each one's folder, which keeps that name only and is neither listed
/// nor entered. A folder a root already listed keeps its listing. One `symlink_metadata` per file
/// says whether it is a regular file at arming; anything else, a missing file included, is
/// skipped without a gap, as a listing would skip it.
pub(super) fn files(
    queues: &[OwnedFd],
    files: &[PathBuf],
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    if files.is_empty() {
        return;
    }
    let mut by_path: HashMap<PathBuf, WatchKey> = table
        .folders
        .iter()
        .map(|(&key, folder)| (folder.path.clone(), key))
        .collect();
    let mut more = 0;
    let mut next_queue = 0_usize;
    for path in files {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            continue;
        };
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file()) {
            continue;
        }
        if let Some(&key) = by_path.get(folder)
            && let Some(seen) = table.folders.get_mut(&key)
        {
            seen.files.entry(name.to_owned()).or_default();
            continue;
        }
        if table.folders.len() >= bound {
            more += 1;
            continue;
        }
        let q = next_queue % queues.len();
        next_queue = next_queue.wrapping_add(1);
        match inotify::add_watch(queues[q].as_fd(), folder, EVENTS) {
            Ok(wd) => {
                let key = WatchKey { queue: q as u8, wd };
                let seen = table.folders.entry(key).or_insert_with(|| Folder {
                    path: folder.to_path_buf(),
                    files: HashMap::new(),
                    dirs: HashSet::new(),
                    came: None,
                    listed: false,
                    listed_children: BTreeSet::new(),
                });
                seen.files.entry(name.to_owned()).or_default();
                by_path.insert(folder.to_path_buf(), key);
            }
            Err(error) => gaps.push(watch_error(folder.to_path_buf(), error)),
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

fn watch_error(folder: PathBuf, error: Errno) -> Gap {
    if error == Errno::NOSPC {
        return Gap::Lost(
            "the account's inotify watch limit is reached (fs.inotify.max_user_watches)".into(),
        );
    }
    Gap::Folder {
        folder,
        why: io::Error::from(error).to_string(),
    }
}
