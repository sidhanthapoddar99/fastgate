//! Identity and search permission of the two shared host temp directories.

use crate::{Refused, Root, Stamp};
use fastgate_tree::{Answer, Ask, StableDirectory};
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
        let anchor = Identity::of(stamp)?;
        if expected.is_some_and(|stamp| Identity::of(&stamp).ok() != Some(anchor)) {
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
        Err(Refused::Errno(Errno::ACCESS | Errno::PERM | Errno::ROFS)) => Identity::of(stamp),
        _ => Err(Refused::AccessContext),
    }
}

fn descriptor_access(root: &Root, requested: Access) -> Result<(), Refused> {
    accessat(root.fd(), ".", requested, AtFlags::EACCESS).map_err(Refused::Errno)
}

/// Compare only the fields that identify a stable directory and its permissions. Its size,
/// link count, mtime and ctime can all change as unrelated peers make and remove entries.
pub fn same_shared_temp(left: &Stamp, right: &Stamp) -> bool {
    left.same_stable_directory(right)
}

/// The exact persistent ancestors of a queue lease's temporary directory.
pub fn lease_ancestor_path(path: &Path) -> bool {
    let path = path.as_os_str().as_encoded_bytes();
    matches!(path, b"/" | b"/tmp")
        || path.starts_with(b"/tmp/.fastgate-")
            && path == format!("/tmp/.fastgate-{}", rustix::process::geteuid().as_raw()).as_bytes()
}

/// A stable observation of an exact lease ancestor. Secret paths and aliases are refused by
/// the pinned-root reader. Birth time detects replacement within the two reads, not in keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseAncestor(Identity);

impl LeaseAncestor {
    pub fn read(path: &Path, expected: Option<Stamp>) -> Result<Self, Refused> {
        if !lease_ancestor_path(path) {
            return Err(Refused::NotALabel);
        }
        Self::pin(path, expected)
    }

    fn pin(path: &Path, expected: Option<Stamp>) -> Result<Self, Refused> {
        let root = Root::pin(path)?;
        let live = root.stamp();
        if expected
            .as_ref()
            .is_some_and(|first| !same_shared_temp(first, live))
        {
            return Err(Refused::Changed);
        }
        Ok(Self(Identity::of(live)?))
    }

    pub fn answer(&self) -> Answer {
        self.0.lease_ancestor()
    }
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

    #[test]
    fn lease_ancestor_stat_rejects_noncanonical_and_ephemeral_names() {
        let private = format!("/tmp/.fastgate-{}", rustix::process::geteuid().as_raw());
        for path in ["/", "/tmp", &private] {
            assert!(lease_ancestor_path(Path::new(path)));
        }
        for path in [
            "/dev/shm",
            "/tmp/",
            "/tmp//.fastgate-0",
            "/tmp/.fastgate-0/run-anything",
            "/tmp/.fastgate-0/..",
        ] {
            assert_eq!(
                LeaseAncestor::read(Path::new(path), None),
                Err(Refused::NotALabel)
            );
        }
    }

    #[test]
    fn lease_ancestor_stat_survives_contents_but_detects_mode_and_inode_changes() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().canonicalize().unwrap().join("ancestor");
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o700)).unwrap();
        let first = LeaseAncestor::pin(&path, None).unwrap();
        let stamp = *Root::pin(&path).unwrap().stamp();
        fs::create_dir(path.join("other-lease")).unwrap();
        assert_eq!(LeaseAncestor::pin(&path, Some(stamp)), Ok(first));

        fs::set_permissions(&path, Permissions::from_mode(0o750)).unwrap();
        let chmod = LeaseAncestor::pin(&path, None).unwrap();
        assert_ne!(chmod.answer(), first.answer());
        assert_eq!(
            LeaseAncestor::pin(&path, Some(stamp)),
            Err(Refused::Changed)
        );

        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o750)).unwrap();
        let renamed = LeaseAncestor::pin(&path, None).unwrap();
        assert_ne!(renamed.answer(), chmod.answer());
    }

    #[test]
    fn lease_ancestor_stat_binds_owner_and_group_but_not_birth_in_the_answer() {
        let root = Root::pin(Path::new("/")).unwrap();
        let first = Identity::of(root.stamp()).unwrap();
        for changed in [
            Identity {
                directory: StableDirectory {
                    meta: fastgate_tree::Meta {
                        uid: first.directory.meta.uid ^ 1,
                        ..first.directory.meta
                    },
                    ..first.directory
                },
                ..first
            },
            Identity {
                directory: StableDirectory {
                    meta: fastgate_tree::Meta {
                        gid: first.directory.meta.gid ^ 1,
                        ..first.directory.meta
                    },
                    ..first.directory
                },
                ..first
            },
        ] {
            assert_ne!(first.lease_ancestor(), changed.lease_ancestor());
        }
        let other_birth = Identity {
            birth: first.birth ^ 1,
            ..first
        };
        assert_ne!(first, other_birth);
        assert_eq!(first.lease_ancestor(), other_birth.lease_ancestor());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    mount: u64,
    birth: i64,
    directory: StableDirectory,
}

impl Identity {
    fn of(stamp: &Stamp) -> Result<Self, Refused> {
        Ok(Self {
            mount: stamp.mount(),
            birth: stamp.born(),
            directory: stamp
                .stable_directory()
                .ok_or_else(|| Refused::Kind(stamp.kind()))?,
        })
    }

    fn lease_ancestor(self) -> Answer {
        Answer::LeaseAncestor(Box::new(fastgate_tree::LeaseAncestor {
            meta: self.directory.meta,
            device: self.directory.device,
            inode: self.directory.inode,
            mount: self.mount,
        }))
    }
}
