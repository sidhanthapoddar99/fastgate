//! The test executables of a target's last passing run in one checkout, kept so a later build can
//! say whether it made the same bytes again. Nothing here can authorize reuse.

use super::{Results, feed, read, write_ordinary};
use crate::Unkeyable;
use fastgate_base::fs::{inspect::Identity, regular};
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// One executable's bytes, and the file that held them.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct BinaryStamp {
    pub sha256: String,
    /// The file's identity, so a build that left the file alone reads as unchanged, not rebuilt.
    pub identity: serde_json::Value,
}

impl BinaryStamp {
    /// Hashes the executable at `path`. It must be the file `built` names before and after the
    /// read, so the bytes hashed are the ones its build left.
    pub fn read(path: &Path, built: &Identity) -> Result<Self, String> {
        let mut file = match regular::open(path) {
            Ok(Some(file)) => file,
            Ok(None) => return Err("the executable is gone".into()),
            Err(_) => return Err("the executable is not a regular file fastgate can read".into()),
        };
        let unchanged = |file: &File| Identity::from_file(file).is_ok_and(|now| now == *built);
        if !unchanged(&file) {
            return Err("the executable changed after its build".into());
        }
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => hash.update(&buffer[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(format!("the executable could not be read ({error})")),
            }
        }
        if !unchanged(&file) {
            return Err("the executable changed while it was read".into());
        }
        Ok(Self {
            sha256: hex::encode(hash.finalize()),
            identity: serde_json::to_value(built)
                .map_err(|error| format!("the executable's identity has no record ({error})"))?,
        })
    }
}

/// The most executables one target's record keeps. Past it, the record keeps only the latest run's,
/// so build shapes that are never built again cannot grow it without end.
const KEPT: usize = 64;

impl Results {
    /// The executables the target's passing runs in this checkout last built, by file path, so an
    /// executable is only ever compared with an earlier build of the same file. Another build
    /// shape, such as a group build that unifies other features, writes another path and keeps
    /// its own last pass. `None` when none was kept or the record cannot be read.
    pub fn passing_binaries(
        &self,
        root: &Path,
        target: &str,
    ) -> Option<BTreeMap<PathBuf, BinaryStamp>> {
        read(&self.binaries_path(root, target))
    }

    /// Keeps `built` as the last passing build of each of those executables. Executables at other
    /// paths keep their record while their file exists.
    pub fn keep_passing_binaries(
        &self,
        root: &Path,
        target: &str,
        built: &BTreeMap<PathBuf, BinaryStamp>,
    ) -> Result<(), Unkeyable> {
        let mut kept = self.passing_binaries(root, target).unwrap_or_default();
        kept.retain(|path, _| std::fs::symlink_metadata(path).is_ok());
        kept.extend(
            built
                .iter()
                .map(|(path, stamp)| (path.clone(), stamp.clone())),
        );
        if kept.len() > KEPT {
            kept.clone_from(built);
        }
        let data = serde_json::to_vec(&kept).map_err(super::unavailable)?;
        write_ordinary(&self.binaries_path(root, target), &data).map_err(super::unavailable)
    }

    fn binaries_path(&self, root: &Path, target: &str) -> PathBuf {
        let mut hash = Sha256::new();
        feed(&mut hash, b"passing binaries by path v2", target.as_bytes());
        let key = hex::encode(self.keys.for_result(&hash.finalize().into()));
        self.memo_path(root, &key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(path: &Path) -> Identity {
        let meta = std::fs::symlink_metadata(path).unwrap();
        Identity::from_path(path, &meta).unwrap()
    }

    #[test]
    fn a_stamp_hashes_the_bytes_its_build_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t");
        std::fs::write(&path, b"abc").unwrap();
        let stamp = BinaryStamp::read(&path, &identity(&path)).unwrap();
        assert_eq!(
            stamp.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_file_replaced_after_its_build_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t");
        std::fs::write(&path, b"abc").unwrap();
        let built = identity(&path);
        let next = dir.path().join("next");
        std::fs::write(&next, b"abcd").unwrap();
        std::fs::rename(&next, &path).unwrap();
        let refused = BinaryStamp::read(&path, &built).unwrap_err();
        assert!(refused.contains("changed after its build"), "{refused}");
        std::fs::remove_file(&path).unwrap();
        let gone = BinaryStamp::read(&path, &built).unwrap_err();
        assert!(gone.contains("gone"), "{gone}");
    }

    #[test]
    fn each_executable_path_keeps_its_own_last_pass_while_its_file_exists() {
        let root = tempfile::tempdir().unwrap();
        let home_dir = tempfile::tempdir().unwrap();
        let located = fastgate_store::Located {
            path: home_dir.path().into(),
            source: fastgate_store::Source::Default,
        };
        let home = fastgate_store::Home::open(&located).unwrap();
        let project = fastgate_store::ProjectId::explicit("binaries-tests").unwrap();
        let store = Results::open_verdict(&home, &project).unwrap();
        let stamp = |sha256: &str| BinaryStamp {
            sha256: sha256.into(),
            identity: serde_json::Value::Null,
        };
        let group = root.path().join("t-group");
        let alone = root.path().join("t-alone");
        std::fs::write(&group, b"g").unwrap();
        std::fs::write(&alone, b"a").unwrap();
        let only = |path: &Path, sha256: &str| BTreeMap::from([(path.to_owned(), stamp(sha256))]);

        store
            .keep_passing_binaries(root.path(), "t", &only(&group, "g1"))
            .unwrap();
        store
            .keep_passing_binaries(root.path(), "t", &only(&alone, "a1"))
            .unwrap();
        let kept = store.passing_binaries(root.path(), "t").unwrap();
        assert_eq!(kept.get(&group), Some(&stamp("g1")));
        assert_eq!(kept.get(&alone), Some(&stamp("a1")));
        assert!(store.passing_binaries(root.path(), "other").is_none());

        std::fs::remove_file(&group).unwrap();
        store
            .keep_passing_binaries(root.path(), "t", &only(&alone, "a2"))
            .unwrap();
        let kept = store.passing_binaries(root.path(), "t").unwrap();
        assert_eq!(kept, only(&alone, "a2"));
    }
}
