//! Answer the filesystem type and mount flags through a pinned name.

use super::{Root, check_label};
use crate::{Refused, Stamp};
use fastgate_tree::FileSystemKind;
use rustix::fs::{OFlags, StatFs, fstatfs};
use std::path::Path;

impl Root {
    /// Reads the type and mount flags of the object whose stamp the caller already observed.
    /// Opening the name never follows a link or crosses another mount.
    pub fn filesystem_kind(
        &self,
        path: &Path,
        expected: &Stamp,
    ) -> Result<FileSystemKind, Refused> {
        let fd = self.open(check_label(path)?, OFlags::PATH)?;
        if Stamp::of_on(&fd, self.mount())? != *expected {
            return Err(Refused::Changed);
        }
        let stat = fstatfs(&fd).map_err(Refused::Errno)?;
        if self.stat(path)? != *expected {
            return Err(Refused::Changed);
        }
        Ok(filesystem_kind(stat))
    }
}

fn filesystem_kind(stat: StatFs) -> FileSystemKind {
    FileSystemKind {
        magic: stat.f_type as u64,
        flags: stat.f_flags as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::fs::statfs;

    #[test]
    fn capacity_counters_do_not_change_the_filesystem_kind() {
        let first = statfs(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut after = first;
        after.f_blocks ^= 1;
        after.f_bfree ^= 1;
        after.f_bavail ^= 1;
        after.f_files ^= 1;
        after.f_ffree ^= 1;
        assert_eq!(filesystem_kind(first), filesystem_kind(after));
    }

    #[test]
    fn the_filesystem_kind_reader_rejects_another_objects_stamp() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = Root::pin(path).unwrap();
        let manifest = Path::new("Cargo.toml");
        let filesystem = root.filesystem_kind(manifest, &root.stat(manifest).unwrap());
        assert_eq!(
            filesystem,
            Ok(filesystem_kind(statfs(path.join(manifest)).unwrap()))
        );
        assert_eq!(
            root.filesystem_kind(manifest, root.stamp()),
            Err(Refused::Changed)
        );
    }
}
