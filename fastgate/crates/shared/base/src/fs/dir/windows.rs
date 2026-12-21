use super::{Dir, Entry};
use crate::fs::file::{self, FileId};
use crate::fs::windows_rules as rules;
use std::fs::File;
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) fn open(path: &Path) -> io::Result<File> {
    // The handle asks for data access, because a handle with none denies nothing by its share
    // mode, and the folder could then be renamed while it is held.
    let held = File::options()
        .access_mode(rules::PINNED_DIR_ACCESS)
        .share_mode(rules::PINNED_DIR_SHARE)
        .custom_flags(rules::FILE_FLAG_BACKUP_SEMANTICS | rules::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if !rules::plain_folder(held.metadata()?.file_attributes()) {
        return Err(io::Error::other("expected a plain folder, not a link"));
    }
    Ok(held)
}

pub(super) fn open_unlinked(path: &Path) -> io::Result<File> {
    open(path)
}

/// The held folder denies delete sharing, so it cannot be renamed while held.
pub(super) fn folder_path(dir: &Dir) -> io::Result<PathBuf> {
    Ok(dir.path.clone())
}

pub(super) fn create_new(dir: &Dir, name: &str) -> io::Result<File> {
    // A new file is never a link: `create_new` fails on any existing name, a reparse point too.
    File::options()
        .write(true)
        .create_new(true)
        .custom_flags(rules::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir.path.join(name))
}

pub(super) fn rename_new(dir: &Dir, from: &str, to: &str) -> io::Result<()> {
    let (from, to) = (dir.path.join(from), dir.path.join(to));
    let text = |p: &Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("the path is not Unicode"))
    };
    // No replace flag, so a taken name fails; write-through, so the move is on disk on return.
    winsafe::MoveFileEx(
        &text(&from)?,
        Some(&text(&to)?),
        winsafe::co::MOVEFILE::WRITE_THROUGH,
    )
    .map_err(|e| {
        let error = io::Error::from_raw_os_error(e.raw() as i32);
        if rules::name_taken(error.raw_os_error()) {
            io::Error::new(io::ErrorKind::AlreadyExists, error)
        } else {
            error
        }
    })
}

pub(super) fn remove(dir: &Dir, name: &str) -> io::Result<()> {
    std::fs::remove_file(dir.path.join(name))
}

pub(super) fn remove_folder(dir: &Dir, name: &str) -> io::Result<()> {
    std::fs::remove_dir(dir.path.join(name))
}

pub(super) fn entry_id(dir: &Dir, name: &str) -> io::Result<FileId> {
    file::id_at(&dir.path.join(name))
}

pub(super) fn sync(dir: &Dir) -> io::Result<()> {
    let open = rules::folder_flush();
    File::options()
        .access_mode(open.access)
        .custom_flags(open.flags)
        .open(&dir.path)?
        .sync_all()
}

pub(super) fn open_in(dir: &Dir, name: &str) -> io::Result<File> {
    open(&dir.path.join(name))
}

pub(super) fn names(dir: &Dir) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir.path)? {
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    Ok(names)
}

pub(super) fn entry(dir: &Dir, name: &str) -> io::Result<Entry> {
    let meta = std::fs::symlink_metadata(dir.path.join(name))?;
    let modified = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        });
    Ok(Entry {
        plain_file: rules::plain_file(meta.file_attributes()) && meta.is_file(),
        modified_secs: modified,
    })
}
