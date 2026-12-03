//! Identity and search permission of the two shared host temp directories.

use crate::{Kind, Refused, Root, Stamp};
use fastgate_tree::Ask;
use rustix::fs::{Access, AtFlags, accessat};
use rustix::io::Errno;
use std::path::Path;

/// The exact anchors eligible for a traversal-only answer.
pub fn shared_temp_path(path: &Path) -> bool {
    matches!(path.as_os_str().as_encoded_bytes(), b"/tmp" | b"/dev/shm")
}

/// The label as spelled below a pinned root, including a mount rooted on the anchor itself.
pub fn shared_temp_traversal<'a>(root: &'a Path, path: &Path, ask: Ask) -> Option<&'a Path> {
    if ask != Ask::ENTER {
        return None;
    }
    match (
        root.as_os_str().as_encoded_bytes(),
        path.as_os_str().as_encoded_bytes(),
    ) {
        (b"/", b"tmp") => Some(Path::new("/tmp")),
        (b"/", b"dev/shm") | (b"/dev", b"shm") => Some(Path::new("/dev/shm")),
        (b"/tmp" | b"/dev/shm", b"") => Some(root),
        _ => None,
    }
}

/// A proof that a directory used only for traversal keeps its identity across samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedTemp {
    anchor: Identity,
    host: Identity,
    dev: Option<Identity>,
}

impl SharedTemp {
    pub fn read(path: &Path, expected: Option<Stamp>) -> Result<Self, Refused> {
        if !shared_temp_path(path) {
            return Err(Refused::NotALabel);
        }
        let host = protected_parent(Path::new("/"))?;
        let dev = (path == Path::new("/dev/shm"))
            .then(|| protected_parent(Path::new("/dev")))
            .transpose()?;
        let root = Root::pin(path)?;
        let stamp = root.stamp();
        if stamp.mode() != 0o1777
            || stamp.uid() != 0
            || root.file_system().operational_reason().is_some()
        {
            return Err(Refused::AccessContext);
        }
        let anchor = Identity::of(stamp);
        if expected.is_some_and(|stamp| Identity::of(&stamp) != anchor) {
            return Err(Refused::Changed);
        }
        descriptor_access(&root, Access::EXEC_OK)?;
        Ok(Self { anchor, host, dev })
    }
}

fn protected_parent(path: &Path) -> Result<Identity, Refused> {
    let root = Root::pin(path)?;
    let stamp = root.stamp();
    if stamp.uid() != 0 || stamp.mode() & 0o022 != 0 {
        return Err(Refused::AccessContext);
    }
    match descriptor_access(&root, Access::WRITE_OK) {
        Err(Refused::Errno(Errno::ACCESS | Errno::PERM | Errno::ROFS)) => Ok(Identity::of(stamp)),
        _ => Err(Refused::AccessContext),
    }
}

fn descriptor_access(root: &Root, requested: Access) -> Result<(), Refused> {
    accessat(root.fd(), ".", requested, AtFlags::EACCESS).map_err(Refused::Errno)
}

/// Compare only the fields that identify a stable directory and its permissions. Its size,
/// link count, mtime and ctime can all change as unrelated peers make and remove entries.
pub fn same_shared_temp(left: &Stamp, right: &Stamp) -> bool {
    left.kind() == Kind::Directory && Identity::of(left) == Identity::of(right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_tree::AccessMode;

    #[test]
    fn only_a_traversal_of_an_exact_host_anchor_is_eligible() {
        let host = Path::new("/");
        let tmp = Path::new("tmp");
        assert_eq!(
            shared_temp_traversal(host, tmp, Ask::ENTER),
            Some(Path::new("/tmp"))
        );
        for extra in [
            Ask::STAT,
            Ask::LIST,
            Ask::EXISTS,
            Ask::READ,
            Ask::access(AccessMode::EXECUTE),
        ] {
            assert_eq!(shared_temp_traversal(host, tmp, Ask::ENTER | extra), None);
        }
        for alias in ["var/tmp", "dev/shm/other", "dev/shm/..", "tmp/"] {
            assert_eq!(
                shared_temp_traversal(host, Path::new(alias), Ask::ENTER),
                None
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    kind: Kind,
    mount: u64,
    device: (u32, u32),
    inode: u64,
    birth: i64,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl Identity {
    fn of(stamp: &Stamp) -> Self {
        Self {
            kind: stamp.kind(),
            mount: stamp.mount(),
            device: stamp.device(),
            inode: stamp.inode(),
            birth: stamp.born(),
            mode: stamp.mode(),
            uid: stamp.uid(),
            gid: stamp.gid(),
        }
    }
}
