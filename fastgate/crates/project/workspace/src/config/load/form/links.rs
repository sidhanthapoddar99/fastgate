//! Refuses symbolic links for `.fastgate/` and its config folders, because Git answers nothing
//! beyond a linked folder. Linked config files inside them are followed.

use crate::config::form::files;
use crate::config::load::PROJECT_FOLDER;
use crate::config::load::discover::unreadable;
use crate::config::load::found::Found;
use fastgate_base::fs::inspect;
use std::path::{Path, PathBuf};

/// Refuses symbolic links for `.fastgate/` and the config folders inside it.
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
}
