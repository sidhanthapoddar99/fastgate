//! Arming: one listing and one watch per folder, no `stat` per file.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

use rustix::{
    fd::AsFd,
    fs::inotify::{self, WatchFlags},
    io::Errno,
};

use super::{
    Gap,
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
/// its first path.
pub(super) fn walk(
    inotify: impl AsFd,
    roots: &[PathBuf],
    prune: &dyn Fn(&Path) -> bool,
    bound: usize,
    table: &mut Table,
    gaps: &mut Vec<Gap>,
) {
    let mut queued: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<PathBuf> = roots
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
        let Some(files) = list(&path, prune, &mut queued, &mut queue, gaps) else {
            continue;
        };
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

/// The regular files of one folder by name, and its real subfolders queued. A folder that is
/// gone or is not a folder holds nothing to watch, so it is skipped without a gap.
fn list(
    path: &Path,
    prune: &dyn Fn(&Path) -> bool,
    queued: &mut HashSet<PathBuf>,
    queue: &mut VecDeque<PathBuf>,
    gaps: &mut Vec<Gap>,
) -> Option<HashMap<OsString, Seen>> {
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
    let mut files = HashMap::new();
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
            let sub = entry.path();
            if !prune(&sub) && queued.insert(sub.clone()) {
                queue.push_back(sub);
            }
        }
    }
    Some(files)
}

fn watch_error(error: Errno) -> String {
    if error == Errno::NOSPC {
        return "the account's inotify watch limit is reached (fs.inotify.max_user_watches)"
            .to_owned();
    }
    io::Error::from(error).to_string()
}
