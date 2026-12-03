//! Proves that a directory open still names the same readable anchor.

use crate::root::check_label;
use crate::{Kind, Refused, Root, Stamp};
use fastgate_tree::DirectoryIdentity;
use rustix::fd::AsFd;
use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, ResolveFlags, accessat, openat2};
use std::path::Path;

const FLAGS: OFlags = OFlags::DIRECTORY
    .union(OFlags::RDONLY)
    .union(OFlags::CLOEXEC);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectoryAnchor {
    pub identity: DirectoryIdentity,
    mount: u64,
    born: i64,
}

impl DirectoryAnchor {
    pub fn read(path: &Path, expected: Option<&Stamp>, search: bool) -> Result<Self, Refused> {
        check_label(path.strip_prefix("/").map_err(|_| Refused::NotALabel)?)?;
        let fd = openat2(CWD, path, FLAGS, Mode::empty(), ResolveFlags::NO_SYMLINKS)
            .map_err(Refused::Errno)?;
        Self::confirmed(&fd, expected, search)
    }

    fn confirmed(fd: impl AsFd, expected: Option<&Stamp>, search: bool) -> Result<Self, Refused> {
        if search {
            accessat(&fd, ".", Access::EXEC_OK, AtFlags::EACCESS).map_err(Refused::Errno)?;
        }
        let found = Self::of(&Stamp::of(fd)?);
        if expected.is_some_and(|stamp| stamp.kind() != Kind::Directory || Self::of(stamp) != found)
        {
            return Err(Refused::Changed);
        }
        Ok(found)
    }

    pub fn same(first: &Stamp, second: &Stamp) -> bool {
        first.kind() == Kind::Directory
            && second.kind() == Kind::Directory
            && Self::of(first) == Self::of(second)
    }

    fn of(stamp: &Stamp) -> Self {
        Self {
            identity: DirectoryIdentity {
                device: stamp.device(),
                inode: stamp.inode(),
            },
            mount: stamp.mount(),
            born: stamp.born(),
        }
    }
}

impl Root {
    /// Opens from the pinned root and checks the narrow identity against the walk's stamp.
    pub fn directory_anchor(
        &self,
        path: &Path,
        stamp: &Stamp,
        search: bool,
    ) -> Result<DirectoryAnchor, Refused> {
        let fd = self.open(check_label(path)?, FLAGS)?;
        DirectoryAnchor::confirmed(&fd, Some(stamp), search)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_replaced_root_misses_even_when_the_kind_and_path_stay_the_same() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().canonicalize().unwrap().join("root");
        fs::create_dir(&path).unwrap();
        let stamp = *Root::pin(&path).unwrap().stamp();
        let first = DirectoryAnchor::read(&path, Some(&stamp), true).unwrap();

        fs::create_dir(path.join("another-entry")).unwrap();
        assert_eq!(
            DirectoryAnchor::read(&path, Some(&stamp), true).unwrap(),
            first
        );

        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::create_dir(&path).unwrap();
        assert_eq!(
            DirectoryAnchor::read(&path, Some(&stamp), true),
            Err(Refused::Changed)
        );
        assert_ne!(
            DirectoryAnchor::read(&path, None, true).unwrap().identity,
            first.identity
        );
    }
}
