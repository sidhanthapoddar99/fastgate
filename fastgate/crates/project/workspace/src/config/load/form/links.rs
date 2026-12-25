//! Refuses symbolic links inside `.fastgate/` and its config or script folders.

use crate::config::form::files;
use crate::config::load::PROJECT_FOLDER;
use crate::config::load::discover::unreadable;
use crate::config::load::found::Found;
use fastgate_base::fs::inspect;
use std::path::{Path, PathBuf};

/// Refuses symbolic links for `.fastgate/`, its config folders and files under `.fastgate/scripts/`.
pub(super) fn check_folders(root: &Path, found: &mut Found) {
    let mut folders = vec![
        PathBuf::from(PROJECT_FOLDER),
        Path::new(PROJECT_FOLDER).join("local"),
        Path::new(PROJECT_FOLDER).join("scripts"),
    ];
    for shelf in files::Shelf::ALL {
        folders.push(Path::new(PROJECT_FOLDER).join(shelf.name()));
        folders.push(Path::new(PROJECT_FOLDER).join("local").join(shelf.name()));
    }
    for rel in folders {
        match inspect::metadata(root, &rel) {
            Ok(Some(meta)) if !meta.is_dir() => {
                let err = std::io::Error::other("expected a plain folder without symbolic links");
                found.faults.push(unreadable(&root.join(&rel), &err));
            }
            Err(err) => found.faults.push(unreadable(&root.join(&rel), &err)),
            _ => {}
        }
    }
    for rel in files::scripts(root) {
        if let Err(err) = inspect::regular(root, &rel) {
            found.faults.push(unreadable(&root.join(&rel), &err));
        }
    }
}

/// Whether `path` on disk has no symbolic links in its path from `root`.
/// Non-regular files such as named pipes are left to `read_regular`, which refuses them without blocking.
pub(super) fn is_plain_file(root: &Path, path: &Path, found: &mut Found) -> bool {
    if found.instead.iter().any(|(given, _)| given == path) {
        return true;
    }
    let Ok(rel) = path.strip_prefix(root) else {
        return true;
    };
    match inspect::metadata(root, rel) {
        Ok(Some(meta)) if meta.file_type().is_symlink() => {
            let err = std::io::Error::other("expected a regular file without symbolic links");
            found.faults.push(unreadable(path, &err));
            false
        }
        Ok(_) => true,
        Err(err) => {
            found.faults.push(unreadable(path, &err));
            false
        }
    }
}
