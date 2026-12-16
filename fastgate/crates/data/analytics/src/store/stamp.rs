//! What a writer changes in the store's files, so a reader can tell that none wrote.

use super::peek::side;
use fastgate_base::fs::file::{self, FileId};
use std::path::Path;
use std::time::SystemTime;

/// The store's and the `-wal` file's identity, size and time, and whether the `-shm` file is there
/// and which file it is. The `-shm` file's contents are left out, because a reader writes to it too.
/// A file replaced by another of the same size and time still changes the stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreStamp([Option<Seen>; 3]);

type Seen = (FileId, u64, Option<SystemTime>);

impl StoreStamp {
    /// The stamp of the store at `store` now. An absent file counts as absent; a link or anything
    /// but a plain file is an error, because what it leads to can change without changing it.
    pub fn of(store: &Path) -> std::io::Result<Self> {
        let seen = |path: &Path, contents: bool| {
            let meta = match std::fs::symlink_metadata(path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            if file::is_link(&meta) || !meta.is_file() {
                return Err(std::io::Error::other("a store entry is not a plain file"));
            }
            let id = file::id_with_metadata(path, &meta)?;
            Ok(Some(if contents {
                (id, meta.len(), meta.modified().ok())
            } else {
                (id, 0, None)
            }))
        };
        Ok(Self([
            seen(store, true)?,
            seen(&side(store, "-wal"), true)?,
            seen(&side(store, "-shm"), false)?,
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_store_stamps_as_absent_and_a_written_one_changes_it() {
        let dir = tempfile::tempdir().expect("temp");
        let store = dir.path().join("store.sqlite");
        let absent = StoreStamp::of(&store).expect("absent");
        assert_eq!(absent, StoreStamp([None; 3]));
        std::fs::write(&store, "one").expect("store");
        assert_ne!(StoreStamp::of(&store).expect("store"), absent);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_store_file_has_no_stamp() {
        let dir = tempfile::tempdir().expect("temp");
        let store = dir.path().join("store.sqlite");
        std::fs::write(&store, "one").expect("store");
        let other = dir.path().join("other");
        std::fs::write(&other, "").expect("other");
        std::os::unix::fs::symlink(&other, side(&store, "-wal")).expect("link");
        assert!(StoreStamp::of(&store).is_err());
    }
}
