use super::{refusal, unreadable};
use crate::Unkeyable;
use rustix::fs::Stat;
use std::{
    collections::BTreeMap,
    fs::Metadata,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// Filesystem revisions prove stability during a run and never enter a saved cache key.
#[derive(Debug, Eq, PartialEq)]
pub(in crate::declared) struct StoreRevision {
    pub(super) directory: Revision,
    pub(super) alias: Option<Revision>,
    pub(super) consulted: Revisions,
}

pub(super) type Revisions = BTreeMap<PathBuf, Revision>;

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Revision {
    device: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<&Metadata> for Revision {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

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
