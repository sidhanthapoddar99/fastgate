//! A cold, immutable SQLite read can overlap a checkpoint. Compare only a stable file image.

use fastgate_home::regular;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) fn guarded<T>(
    path: &Path,
    read: impl FnOnce() -> fastgate_diag::Result<T>,
) -> fastgate_diag::Result<T> {
    let kept = Image::capture(path).map_err(checkpoint_error)?;
    let result = read();
    kept.verify(path).map_err(checkpoint_error)?;
    result
}

struct Image {
    file: File,
    revision: Revision,
    directory: Revision,
}

impl Image {
    fn capture(path: &Path) -> io::Result<Self> {
        let file = regular::open(path)
            .map_err(|why| {
                io::Error::other(format!("the database image could not be opened: {why:?}"))
            })?
            .ok_or(io::ErrorKind::NotFound)?;
        let revision = Revision::from(&file.metadata()?);
        let directory = directory_revision(path)?;
        let image = Self {
            file,
            revision,
            directory,
        };
        image.verify(path)?;
        Ok(image)
    }

    fn verify(&self, path: &Path) -> io::Result<()> {
        let name = fs::symlink_metadata(path)?;
        if !name.is_file()
            || Revision::from(&name) != self.revision
            || Revision::from(&self.file.metadata()?) != self.revision
            || directory_revision(path)? != self.directory
        {
            return Err(io::Error::other(
                "the timing database changed during the checkpointed read",
            ));
        }
        Ok(())
    }
}

fn directory_revision(path: &Path) -> io::Result<Revision> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("the database has no directory"))?;
    Ok(Revision::from(&fs::metadata(parent)?))
}

#[derive(PartialEq, Eq)]
struct Revision {
    identity: (u64, u64),
    bytes: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl From<&Metadata> for Revision {
    fn from(meta: &Metadata) -> Self {
        Self {
            identity: (meta.dev(), meta.ino()),
            bytes: meta.size(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

fn checkpoint_error(why: io::Error) -> Box<fastgate_diag::Diagnostic> {
    super::limit(&format!("checkpointed insights were unavailable: {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_checkpoint_evidence_is_usable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        fs::write(&path, b"evidence").unwrap();
        assert_eq!(guarded(&path, || Ok(7)).unwrap(), 7);
    }

    #[test]
    fn a_replaced_checkpoint_rejects_a_previously_computed_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let replacement = dir.path().join("replacement");
        fs::write(&path, b"evidence").unwrap();
        fs::write(&replacement, b"evidence").unwrap();
        let result = guarded(&path, || {
            fs::rename(&replacement, &path).unwrap();
            Ok(7)
        });
        assert!(result.unwrap_err().cause.contains("changed"));
    }
}
