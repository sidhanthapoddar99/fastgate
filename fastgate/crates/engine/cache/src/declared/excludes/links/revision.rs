#[cfg(target_os = "linux")]
use super::refusal;
use super::unreadable;
use crate::Unkeyable;
#[cfg(target_os = "linux")]
use rustix::fs::Stat;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::Metadata,
    path::{Path, PathBuf},
};

/// Filesystem revisions prove stability during a run and never enter a saved cache key.
#[derive(Debug, Eq, PartialEq)]
pub(in crate::declared) struct StoreRevision {
    pub(super) directory: Revision,
    pub(super) alias: Option<Revision>,
    pub(super) consulted: Revisions,
}

impl StoreRevision {
    pub(in crate::declared) fn feed_verdict_state(&self, hash: &mut Sha256) {
        self.directory.feed_verdict_state(hash);
        match &self.alias {
            None => hash.update([0]),
            Some(alias) => {
                hash.update([1]);
                alias.feed_verdict_state(hash);
            }
        }
        hash.update((self.consulted.len() as u64).to_le_bytes());
        for (path, rev) in &self.consulted {
            let bytes = path.as_os_str().as_encoded_bytes();
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
            rev.feed_verdict_state(hash);
        }
    }
}

pub(super) type Revisions = BTreeMap<PathBuf, Revision>;

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Revision {
    device: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Revision {
    fn feed_verdict_state(&self, hash: &mut Sha256) {
        hash.update(self.device.to_le_bytes());
        hash.update(self.inode.to_le_bytes());
        hash.update(self.modified.0.to_le_bytes());
        hash.update(self.modified.1.to_le_bytes());
        hash.update(self.changed.0.to_le_bytes());
        hash.update(self.changed.1.to_le_bytes());
    }
}

#[cfg(target_os = "linux")]
impl From<&Metadata> for Revision {
    fn from(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

#[cfg(target_os = "linux")]
impl From<Stat> for Revision {
    fn from(stat: Stat) -> Self {
        Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            modified: (stat.st_mtime as _, stat.st_mtime_nsec as _),
            changed: (stat.st_ctime as _, stat.st_ctime_nsec as _),
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn verify_consulted(store: &Path, consulted: &Revisions) -> Result<(), Unkeyable> {
    for (relative, revision) in consulted {
        let path = store.join(relative);
        let now = path.symlink_metadata().map_err(|_| unreadable(relative))?;
        if Revision::from(&now) != *revision {
            return Err(refusal(&format!(
                "dependency store path {relative:?} changed while it was scanned"
            )));
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
impl Revision {
    pub(super) fn at(path: &Path, meta: &Metadata) -> Result<Self, Unkeyable> {
        use fastgate_base::fs::file;
        let id = file::id_with_metadata(path, meta).map_err(|_| unreadable(path))?;
        Ok(Self {
            device: id.device,
            inode: id.inode,
            modified: file::modified(meta),
            changed: file::changed(meta).unwrap_or_default(),
        })
    }
}
