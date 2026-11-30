//! Copy working files through pinned descriptors into a source publication.

use super::fs::{self, RootIdentity, WITHIN};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{self as unix, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::{Component, Path};

/// The bytes, metadata and name binding checked by the capture.
pub struct CapturedFile {
    pub bytes: Vec<u8>,
    pub stat: Stat,
    pub revision: FileRevision,
}

/// A regular file and the directory chain through which it was captured.
pub struct FileRevision {
    root: RootIdentity,
    parents: Vec<Revision>,
    file: Revision,
}

impl FileRevision {
    /// Recheck the same name, including every parent, without reading its contents.
    pub fn recheck(&self, root: impl AsFd, path: &Path) -> io::Result<()> {
        validate(path)?;
        let (_, actual) = inspect(root, path)?;
        if self.root != actual.root || self.parents != actual.parents || self.file != actual.file {
            return Err(Errno::STALE.into());
        }
        Ok(())
    }
}

/// Open no special file, symlink or multiply linked file for reading. The caller's
/// policy runs on the pinned metadata descriptor before any readable open.
pub fn regular(
    root: impl AsFd,
    path: &Path,
    byte_limit: u64,
    permit: impl FnOnce(BorrowedFd<'_>, &Stat) -> io::Result<()>,
) -> io::Result<CapturedFile> {
    validate(path)?;
    let (node, revision) = inspect(&root, path)?;
    let stat = unix::fstat(&node)?;
    revision.file.check(&stat)?;
    permit(node.as_fd(), &stat)?;
    let len = u64::try_from(stat.st_size).map_err(io::Error::other)?;
    if len > byte_limit {
        return Err(Errno::FBIG.into());
    }
    let bytes = copy(&node, &revision.file, len)?;
    revision.recheck(root, path)?;
    Ok(CapturedFile {
        bytes,
        stat,
        revision,
    })
}

fn validate(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        || fast_gate_observe::forbidden(path)
    {
        return Err(Errno::INVAL.into());
    }
    Ok(())
}

fn inspect(root: impl AsFd, path: &Path) -> io::Result<(OwnedFd, FileRevision)> {
    let root_id = RootIdentity::read(&root)?;
    let ancestors = path.ancestors().skip(1);
    let mut parents = Vec::new();
    for parent in ancestors {
        let fd = if parent.as_os_str().is_empty() {
            fs::directory(&root, Path::new("."))?
        } else {
            fs::directory(&root, parent)?
        };
        parents.push(Revision::from(&unix::fstat(&fd)?));
    }
    let node = unix::openat2(
        &root,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        WITHIN,
    )?;
    let stat = unix::fstat(&node)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
        return Err(Errno::PERM.into());
    }
    Ok((
        node,
        FileRevision {
            root: root_id,
            parents,
            file: Revision::from(&stat),
        },
    ))
}

fn copy(node: &OwnedFd, expected: &Revision, len: u64) -> io::Result<Vec<u8>> {
    expected.check(&unix::fstat(node)?)?;
    let file = File::from(unix::open(
        format!("/proc/self/fd/{}", node.as_raw_fd()),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    expected.check(&unix::fstat(&file)?)?;
    let mut bytes = Vec::new();
    (&file).take(len + 1).read_to_end(&mut bytes)?;
    expected.check(&unix::fstat(&file)?)?;
    if bytes.len() as u64 != len {
        return Err(Errno::STALE.into());
    }
    Ok(bytes)
}

#[derive(Eq, PartialEq)]
struct Revision {
    object: (u64, u64),
    size: i64,
    mode: u32,
    links: i128,
    owner: (u32, u32),
    modified: (i64, i128),
    changed: (i64, i128),
}

impl From<&Stat> for Revision {
    fn from(stat: &Stat) -> Self {
        Self {
            object: (stat.st_dev, stat.st_ino),
            size: stat.st_size,
            mode: stat.st_mode,
            links: i128::from(stat.st_nlink),
            owner: (stat.st_uid, stat.st_gid),
            modified: (stat.st_mtime, i128::from(stat.st_mtime_nsec)),
            changed: (stat.st_ctime, i128::from(stat.st_ctime_nsec)),
        }
    }
}

impl Revision {
    fn check(&self, current: &Stat) -> io::Result<()> {
        if *self != Self::from(current) {
            return Err(Errno::STALE.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn an_outside_hardlink_is_refused_before_the_read_policy() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        fs::create_dir(&root).unwrap();
        let private = temp.path().join("private-fixture");
        fs::write(&private, b"outside bytes").unwrap();
        fs::hard_link(&private, root.join("input")).unwrap();
        let dir = File::open(root).unwrap();
        let result = regular(&dir, Path::new("input"), 1024, |_, _| {
            panic!("the multiply linked file reached the read policy")
        });
        assert_eq!(
            result.err().unwrap().raw_os_error(),
            Some(Errno::PERM.raw_os_error())
        );
    }

    #[test]
    fn renaming_an_ancestor_during_capture_refuses_the_original_name() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("nested");
        fs::create_dir(&parent).unwrap();
        fs::write(parent.join("input"), b"bytes").unwrap();
        let dir = File::open(root.path()).unwrap();
        let result = regular(&dir, Path::new("nested/input"), 1024, |_, _| {
            fs::rename(&parent, root.path().join("moved"))?;
            fs::create_dir(&parent)?;
            fs::write(parent.join("input"), b"bytes")
        });
        assert_eq!(
            result.err().unwrap().raw_os_error(),
            Some(Errno::STALE.raw_os_error())
        );
    }
}
